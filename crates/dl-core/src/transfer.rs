use crate::{
    http,
    model::{Fault, Probe, Segment, Source},
    store::Store,
};
use futures_util::StreamExt;
use reqwest::{StatusCode, header};
use std::{path::PathBuf, time::Duration};
use tokio::{
    fs::{File, OpenOptions},
    io::{AsyncSeekExt, AsyncWriteExt},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(crate) struct Transfer {
    pub mega_key: Option<[u8; 32]>,
    pub client: http::Client,
    pub store: Store,
    pub task_id: String,
    pub source: Source,
    pub probe: Probe,
    pub partial: PathBuf,
    pub max_bytes: u64,
    pub cancel: CancellationToken,
}
impl Transfer {
    pub async fn run(self, segments: Vec<Segment>) -> Result<(), Fault> {
        let mut jobs = JoinSet::new();
        for segment in segments {
            if segment
                .end
                .is_some_and(|end| segment.start.checked_add(segment.done) == Some(end))
            {
                continue;
            }
            let worker = self.clone();
            jobs.spawn(async move { worker.segment(segment).await });
        }
        let mut failure = None;
        while let Some(result) = jobs.join_next().await {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    if failure.is_none() {
                        failure = Some(e);
                        self.cancel.cancel();
                    }
                }
                Err(e) => {
                    if failure.is_none() {
                        failure = Some(
                            Fault::new("WORKER_FAILED", "transfer", "Transfer worker failed")
                                .cause(e),
                        );
                        self.cancel.cancel();
                    }
                }
            }
        }
        if let Some(e) = failure {
            Err(e)
        } else if self.cancel.is_cancelled() {
            Err(Fault::cancelled())
        } else {
            Ok(())
        }
    }
    async fn segment(&self, mut segment: Segment) -> Result<(), Fault> {
        let mut file = OpenOptions::new()
            .write(true)
            .open(&self.partial)
            .await
            .map_err(|e| Fault::io("transfer", e))?;
        let mut attempts = Vec::new();
        for attempt in 0..3 {
            let result = self.transfer_segment(&mut file, &mut segment).await;
            // Record only bytes that reached stable storage, including on cancellation.
            file.sync_data()
                .await
                .map_err(|e| Fault::io("checkpoint", e))?;
            self.store.checkpoint(&self.task_id, &segment)?;
            match result {
                Ok(()) => return Ok(()),
                Err(mut e) => {
                    attempts.push(crate::model::Attempt {
                        component: format!(
                            "native-http/segment-{}/attempt-{}",
                            segment.index,
                            attempt + 1
                        ),
                        outcome: e.code.clone(),
                    });
                    let retry = matches!(e.code.as_str(), "NETWORK_ERROR" | "INCOMPLETE")
                        && self.probe.range
                        && (self.probe.etag.is_some() || self.probe.last_modified.is_some())
                        && attempt < 2;
                    if !retry {
                        e.attempts = attempts;
                        return Err(e);
                    }
                    tokio::select! {biased; _=self.cancel.cancelled()=>return Err(Fault::cancelled()), _=tokio::time::sleep(Duration::from_millis(250*(attempt+1)))=>{}}
                }
            }
        }
        Err(Fault::new(
            "TRANSFER_FAILED",
            "transfer",
            "Retries exhausted",
        ))
    }
    async fn transfer_segment(&self, file: &mut File, segment: &mut Segment) -> Result<(), Fault> {
        if self.probe.content_type != crate::pan::baidu::TYPE || !self.probe.range {
            return self.once(file, segment).await;
        }
        let end = segment
            .end
            .ok_or_else(|| Fault::new("INVALID_RANGE", "transfer", "Missing Baidu segment end"))?;
        loop {
            let start = segment
                .start
                .checked_add(segment.done)
                .ok_or_else(|| Fault::new("INVALID_RANGE", "transfer", "Invalid Baidu offset"))?;
            if start == end {
                return Ok(());
            }
            let next = start
                .saturating_add(crate::pan::baidu::RANGE_LIMIT)
                .min(end);
            if !crate::safety::bounded_range_allowed(
                start,
                next,
                end,
                crate::pan::baidu::RANGE_LIMIT,
            ) {
                return Err(Fault::new(
                    "INVALID_RANGE",
                    "transfer",
                    "Invalid Baidu range",
                ));
            }
            let mut part = segment.clone();
            part.end = Some(next);
            let result = self.once(file, &mut part).await;
            segment.done = part.done;
            result?;
        }
    }
    async fn once(&self, file: &mut File, segment: &mut Segment) -> Result<(), Fault> {
        if self.cancel.is_cancelled() {
            return Err(Fault::cancelled());
        }
        let start = segment
            .start
            .checked_add(segment.done)
            .ok_or_else(|| Fault::new("STATE_ERROR", "transfer", "Segment offset overflow"))?;
        if segment.end.is_some_and(|end| start > end) {
            return Err(Fault::new(
                "STATE_ERROR",
                "transfer",
                "Segment exceeds its end",
            ));
        }
        if segment.end.is_some_and(|end| start == end) {
            return Ok(());
        }
        let mut request = http::request(&self.client, &self.source)?;
        if self.probe.range {
            let end = segment.end.ok_or_else(|| {
                Fault::new(
                    "STATE_ERROR",
                    "transfer",
                    "Ranged segment must have a known end",
                )
            })?;
            request = request.header(header::RANGE, format!("bytes={start}-{}", end - 1));
            if let Some(validator) = self
                .probe
                .etag
                .as_ref()
                .or(self.probe.last_modified.as_ref())
            {
                request = request.header(header::IF_RANGE, validator);
            }
        }
        let response = tokio::select! {biased; _=self.cancel.cancelled()=>return Err(Fault::cancelled()), r=request.send()=>r.map_err(|e|Fault::network("transfer",e))?};
        // A server may legally ignore a Range that covers the entire file.
        // Accept its full response only before writing any bytes of the one
        // whole-file segment. Never append a 200 to a resumed or partial range.
        // Validator, length and final byte-count checks below still apply.
        let fresh_full = crate::safety::fresh_whole_allowed(
            response.status() == StatusCode::OK,
            segment.index == 0,
            segment.start,
            segment.done,
            segment.end.unwrap_or(0),
            self.probe.size.unwrap_or(0),
            segment.end.is_some() && self.probe.size.is_some(),
        );
        if self.probe.range && !fresh_full {
            if response.status() != StatusCode::PARTIAL_CONTENT {
                return Err(if response.status() == StatusCode::OK {
                    Fault::new(
                        "SOURCE_CHANGED",
                        "transfer",
                        "Server stopped honoring Range/If-Range; partial bytes were not appended",
                    )
                } else {
                    http::status_error("transfer", response.status())
                });
            }
            let (got_start, got_end, total) = http::parse_range(
                http::text(response.headers(), header::CONTENT_RANGE)
                    .as_deref()
                    .unwrap_or(""),
            )?;
            if got_start != start
                || Some(got_end + 1) != segment.end
                || Some(total) != self.probe.size
            {
                return Err(Fault::new(
                    "SOURCE_CHANGED",
                    "transfer",
                    "Content-Range differs from the selected segment",
                ));
            }
        } else if response.status() != StatusCode::OK {
            return Err(http::status_error("transfer", response.status()));
        }
        if let Some(expected) = &self.probe.etag {
            if http::text(response.headers(), header::ETAG).as_ref() != Some(expected) {
                return Err(Fault::new(
                    "SOURCE_CHANGED",
                    "transfer",
                    "ETag changed or disappeared",
                ));
            }
        } else if let Some(expected) = &self.probe.last_modified
            && http::text(response.headers(), header::LAST_MODIFIED).as_ref() != Some(expected)
        {
            return Err(Fault::new(
                "SOURCE_CHANGED",
                "transfer",
                "Last-Modified changed or disappeared",
            ));
        }
        if let Some(length) = response.content_length()
            && (length > self.max_bytes || segment.end.is_some_and(|end| length != end - start))
        {
            return Err(Fault::new(
                "SOURCE_CHANGED",
                "transfer",
                "Response length changed",
            ));
        }
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(|e| Fault::io("transfer", e))?;
        let mut body = response.bytes_stream();
        let mut since_checkpoint = 0u64;
        loop {
            let chunk = tokio::select! {biased; _=self.cancel.cancelled()=>return Err(Fault::cancelled()), next=body.next()=>next};
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| Fault::network("transfer", e))?;
            // Generated from the same restricted expression checked by Z3 over
            // every u64 input. Reject before disk I/O, including integer overflow.
            if !crate::safety::chunk_allowed(
                segment.start,
                segment.done,
                chunk.len() as u64,
                self.max_bytes,
                segment.end.unwrap_or(0),
                segment.end.is_some(),
            ) {
                let position = segment
                    .start
                    .checked_add(segment.done)
                    .and_then(|n| n.checked_add(chunk.len() as u64));
                return Err(if position.is_none_or(|n| n > self.max_bytes) {
                    Fault::new(
                        "BUDGET_EXCEEDED",
                        "transfer",
                        "Byte budget exceeded; extra payload was not written",
                    )
                } else {
                    Fault::new(
                        "INVALID_RANGE",
                        "transfer",
                        "Response exceeded its declared segment",
                    )
                });
            }
            let chunk = if let Some(key) = &self.mega_key {
                let mut bytes = chunk.to_vec();
                crate::pan::mega::decrypt(key, segment.start + segment.done, &mut bytes)?;
                bytes.into()
            } else {
                chunk
            };
            file.write_all(&chunk)
                .await
                .map_err(|e| Fault::io("transfer", e))?;
            segment.done += chunk.len() as u64;
            since_checkpoint += chunk.len() as u64;
            if since_checkpoint >= 1 << 20 {
                file.sync_data()
                    .await
                    .map_err(|e| Fault::io("checkpoint", e))?;
                self.store.checkpoint(&self.task_id, segment)?;
                since_checkpoint = 0;
            }
        }
        if segment
            .end
            .is_some_and(|end| segment.start + segment.done != end)
        {
            return Err(Fault::new(
                "INCOMPLETE",
                "transfer",
                "Server ended before all selected bytes arrived",
            ));
        }
        Ok(())
    }
}
