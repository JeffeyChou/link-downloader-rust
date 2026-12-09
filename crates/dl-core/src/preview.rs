use crate::{Engine, http, media, model::Fault};
use futures_util::StreamExt;
use image::{ImageDecoder, ImageReader};
use serde::Serialize;
use std::{io::Cursor, path::PathBuf};
use tokio_util::sync::CancellationToken;
const MAX_BYTES: usize = 8 << 20;
#[derive(Clone, Debug, Serialize)]
pub struct Preview {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    #[serde(skip)]
    pub rgba: Vec<u8>,
}
fn decode(bytes: Vec<u8>) -> Result<image::RgbaImage, Fault> {
    let encoded_bytes = bytes.len();
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| Fault::io("preview", e))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 << 20);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| {
        Fault::new(
            "PREVIEW_UNAVAILABLE",
            "preview",
            "Unsupported image or image exceeds decoder limits",
        )
        .cause(format!("encoded_bytes={encoded_bytes}"))
    })?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || decoder.total_bytes() > 64 << 20
    {
        return Err(Fault::new(
            "PREVIEW_TOO_LARGE",
            "preview",
            "Decoded image exceeds geometry or allocation limits",
        ));
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(|_| {
        Fault::new(
            "PREVIEW_UNAVAILABLE",
            "preview",
            "Image decoding failed within bounded limits",
        )
    })?;
    image.apply_orientation(orientation);
    Ok(image.thumbnail(320, 180).to_rgba8())
}
impl Engine {
    pub async fn preview(&self, id: &str, cancel: CancellationToken) -> Result<Preview, Fault> {
        // Snapshot reads and independent cache files do not contend for writer lock.
        let (probe, source) = self.store.probe(id)?;
        let source = if probe.content_type.starts_with("image/") {
            source
        } else {
            if !probe.preview {
                return Err(Fault::new(
                    "NO_PREVIEW",
                    "preview",
                    "No image is available for this probe",
                ));
            }
            let recipe: media::Recipe = self.store.document(&format!("media:{}", probe.id))?;
            recipe
                .thumbnail
                .ok_or_else(|| Fault::new("NO_PREVIEW", "preview", "No thumbnail source"))?
        };
        let directory = self.store.home.join("previews");
        tokio::fs::create_dir_all(&directory)
            .await
            .map_err(|e| Fault::io("preview", e))?;
        let path = directory.join(format!("{}.png", probe.id));
        let bytes = if let Ok(meta) = tokio::fs::symlink_metadata(&path).await {
            if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
                return Err(Fault::new(
                    "PREVIEW_UNAVAILABLE",
                    "preview",
                    "Invalid preview cache entry",
                ));
            }
            tokio::fs::read(&path)
                .await
                .map_err(|e| Fault::io("preview", e))?
        } else {
            let response = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),r=http::request(&self.client,&source)?.send()=>r.map_err(|e|Fault::network("preview",e))?};
            if !response.status().is_success() {
                return Err(http::status_error("preview", response.status()));
            }
            if response
                .content_length()
                .is_some_and(|s| s > MAX_BYTES as u64)
            {
                return Err(Fault::new(
                    "PREVIEW_TOO_LARGE",
                    "preview",
                    "Preview response exceeds 8 MiB",
                ));
            }
            let mut stream = response.bytes_stream();
            let mut bytes = vec![];
            loop {
                let next = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),chunk=stream.next()=>chunk};
                let Some(chunk) = next else { break };
                let chunk = chunk.map_err(|e| Fault::network("preview", e))?;
                if bytes.len() + chunk.len() > MAX_BYTES {
                    return Err(Fault::new(
                        "PREVIEW_TOO_LARGE",
                        "preview",
                        "Preview stream exceeds 8 MiB",
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }
            bytes
        };
        if cancel.is_cancelled() {
            return Err(Fault::cancelled());
        }
        let image = tokio::task::spawn_blocking(move || decode(bytes))
            .await
            .map_err(|e| {
                Fault::new("PREVIEW_UNAVAILABLE", "preview", "Image task failed").cause(e)
            })??;
        if cancel.is_cancelled() {
            return Err(Fault::cancelled());
        }
        if !path.exists() {
            let mut temp =
                tempfile::NamedTempFile::new_in(directory).map_err(|e| Fault::io("preview", e))?;
            image
                .write_to(&mut temp, image::ImageFormat::Png)
                .map_err(|_| {
                    Fault::new("PREVIEW_UNAVAILABLE", "preview", "Cannot encode thumbnail")
                })?;
            if let Err(error) = temp.persist_noclobber(&path)
                && error.error.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(Fault::io("preview", error.error));
            }
        }
        Ok(Preview {
            path,
            width: image.width(),
            height: image.height(),
            rgba: image.into_raw(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_image_and_non_image() {
        assert!(decode(b"<html>not an image</html>".to_vec()).is_err());
        let image = image::RgbaImage::from_pixel(640, 360, image::Rgba([255, 0, 0, 255]));
        let mut bytes = Cursor::new(vec![]);
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let thumbnail = decode(bytes.into_inner()).unwrap();
        assert_eq!(thumbnail.dimensions(), (320, 180));
        assert_eq!(thumbnail.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }
}
