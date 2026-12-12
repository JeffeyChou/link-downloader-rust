pub(crate) mod quark_accounts;
use crate::model::{Fault, Probe, Segment, Source, Task};
use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub(crate) struct Store {
    pub home: PathBuf,
    conn: Arc<Mutex<Connection>>,
}
pub(crate) struct Guard(File);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}
fn db_error(e: impl ToString) -> Fault {
    Fault::new("STATE_ERROR", "state", "Database operation failed").cause(e)
}

fn record_event(conn: &Connection, kind: &str, id: &str, status: &str) -> Result<(), Fault> {
    conn.execute(
        "INSERT INTO events(kind,object_id,status) VALUES (?1,?2,?3)",
        params![kind, id, status],
    )
    .map_err(db_error)?;
    Ok(())
}
impl Store {
    pub fn open(home: &Path) -> Result<Self, Fault> {
        let absolute = std::path::absolute(home).map_err(|e| Fault::io("state", e))?;
        let home = absolute.as_path();
        std::fs::create_dir_all(home).map_err(|e| Fault::io("state", e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| Fault::io("state", e))?;
        }
        let path = home.join("state.sqlite3");
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&path).map_err(|e| Fault::io("state", e))?;
        // Concurrent processes may open a brand-new state directory together.
        // Switching to WAL needs an exclusive database lock and SQLite does not
        // wait for it, so initialization is serialized by a blocking file lock.
        // Once the database is WAL, later opens never switch modes again.
        let init = options
            .open(home.join("init.lock"))
            .map_err(|e| Fault::io("state", e))?;
        init.lock_exclusive().map_err(|e| Fault::io("state", e))?;
        let mut conn = Connection::open(&path).map_err(db_error)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(db_error)?;
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .map_err(db_error)?;
        if !mode.eq_ignore_ascii_case("wal") {
            conn.pragma_update(None, "journal_mode", "WAL")
                .map_err(db_error)?;
        }
        conn.execute_batch("PRAGMA synchronous=FULL;
          CREATE TABLE IF NOT EXISTS probes(id TEXT PRIMARY KEY, body TEXT NOT NULL, source TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS tasks(id TEXT PRIMARY KEY, body TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS documents(id TEXT PRIMARY KEY, body TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, object_id TEXT NOT NULL, status TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS jobs(id TEXT PRIMARY KEY, status TEXT NOT NULL, body TEXT NOT NULL);
          CREATE INDEX IF NOT EXISTS job_status ON jobs(status);
          CREATE TABLE IF NOT EXISTS job_requests(key TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, job_id TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS segments(task_id TEXT, idx INTEGER, start INTEGER, end INTEGER, done INTEGER, PRIMARY KEY(task_id,idx));").map_err(db_error)?;
        quark_accounts::init(&mut conn)?;
        drop(init);
        Ok(Self {
            home: home.into(),
            conn: Arc::new(Mutex::new(conn)),
        })
    }
    pub fn put_document<T: serde::Serialize>(&self, id: &str, value: &T) -> Result<(), Fault> {
        self.conn
            .lock()
            .map_err(db_error)?
            .execute(
                "INSERT OR REPLACE INTO documents VALUES (?1,?2)",
                params![id, serde_json::to_string(value).map_err(db_error)?],
            )
            .map_err(db_error)?;
        Ok(())
    }
    /// Publish all selectable entries from one directory walk atomically.
    pub fn put_documents<T: serde::Serialize>(&self, records: &[(String, T)]) -> Result<(), Fault> {
        let mut conn = self.conn.lock().map_err(db_error)?;
        let tx = conn.transaction().map_err(db_error)?;
        {
            let mut insert = tx
                .prepare("INSERT INTO documents VALUES (?1,?2)")
                .map_err(db_error)?;
            for (key, value) in records {
                insert
                    .execute(params![
                        key,
                        serde_json::to_string(value).map_err(db_error)?
                    ])
                    .map_err(db_error)?;
            }
        }
        tx.commit().map_err(db_error)
    }
    pub fn document<T: serde::de::DeserializeOwned>(&self, id: &str) -> Result<T, Fault> {
        let body: String = self
            .conn
            .lock()
            .map_err(db_error)?
            .query_row("SELECT body FROM documents WHERE id=?1", [id], |r| r.get(0))
            .map_err(db_error)?;
        serde_json::from_str(&body).map_err(db_error)
    }
    pub fn optional_document<T: serde::de::DeserializeOwned>(
        &self,
        id: &str,
    ) -> Result<Option<T>, Fault> {
        let body: Option<String> = self
            .conn
            .lock()
            .map_err(db_error)?
            .query_row("SELECT body FROM documents WHERE id=?1", [id], |r| r.get(0))
            .optional()
            .map_err(db_error)?;
        body.map(|body| serde_json::from_str(&body).map_err(db_error))
            .transpose()
    }
    pub fn lock(&self) -> Result<Guard, Fault> {
        self.named_lock(
            "writer.lock",
            "Another operation is mutating this data directory",
        )
    }
    fn service_file(&self) -> Result<File, Fault> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.home.join("worker-service.lock"))
            .map_err(|e| Fault::io("worker", e))
    }
    pub fn service_running(&self) -> Result<bool, Fault> {
        let file = self.service_file()?;
        match FileExt::try_lock_shared(&file) {
            Ok(()) => Ok(false),
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(true),
            Err(e) => Err(Fault::io("worker", e)),
        }
    }
    pub fn service_lock(&self) -> Result<Guard, Fault> {
        let file = self.service_file()?;
        FileExt::lock_exclusive(&file).map_err(|e| Fault::io("worker", e))?;
        Ok(Guard(file))
    }
    pub fn worker_lock(&self) -> Result<Guard, Fault> {
        self.named_lock("worker.lock", "Another worker owns this data directory")
    }
    fn named_lock(&self, name: &str, message: &str) -> Result<Guard, Fault> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.home.join(name))
            .map_err(|e| Fault::io("state", e))?;
        FileExt::try_lock_exclusive(&file).map_err(|_| Fault::new("BUSY", "state", message))?;
        Ok(Guard(file))
    }
    pub fn events(&self, after: u64, limit: usize) -> Result<Vec<crate::events::Event>, Fault> {
        let conn = self.conn.lock().map_err(db_error)?;
        let mut statement = conn
            .prepare(
                "SELECT seq,kind,object_id,status FROM events WHERE seq>?1 ORDER BY seq LIMIT ?2",
            )
            .map_err(db_error)?;
        statement
            .query_map(params![after, limit], |r| {
                Ok(crate::events::Event {
                    seq: r.get(0)?,
                    kind: r.get(1)?,
                    id: r.get(2)?,
                    status: r.get(3)?,
                })
            })
            .map_err(db_error)?
            .map(|r| r.map_err(db_error))
            .collect()
    }
    pub fn job(&self, id: &str) -> Result<crate::jobs::SavedJob, Fault> {
        let body: Option<String> = self
            .conn
            .lock()
            .map_err(db_error)?
            .query_row("SELECT body FROM jobs WHERE id=?1", [id], |r| r.get(0))
            .optional()
            .map_err(db_error)?;
        serde_json::from_str(&body.ok_or_else(|| Fault::new("NOT_FOUND", "job", "Unknown job ID"))?)
            .map_err(db_error)
    }
    pub fn jobs(
        &self,
        status: Option<&str>,
        limit: usize,
        ascending: bool,
    ) -> Result<Vec<crate::jobs::SavedJob>, Fault> {
        let conn = self.conn.lock().map_err(db_error)?;
        let sql = format!(
            "SELECT {} FROM jobs WHERE {} ORDER BY rowid {} LIMIT ?2",
            // Public unfiltered lists omit private inputs and potentially large
            // completed results. Filtered reads are worker-internal records.
            if status.is_none() {
                "json_set(body,'$.input',NULL,'$.result',NULL)"
            } else {
                "body"
            },
            if status.is_some() {
                "status=?1"
            } else {
                "?1 IS NULL"
            },
            if ascending { "ASC" } else { "DESC" }
        );
        let mut query = conn.prepare(&sql).map_err(db_error)?;
        query
            .query_map(params![status, limit], |r| r.get::<_, String>(0))
            .map_err(db_error)?
            .map(|row| serde_json::from_str(&row.map_err(db_error)?).map_err(db_error))
            .collect()
    }
    pub fn create_job(
        &self,
        job: crate::jobs::SavedJob,
        key: Option<&str>,
        fingerprint: &str,
    ) -> Result<crate::jobs::SavedJob, Fault> {
        let mut conn = self.conn.lock().map_err(db_error)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
        if let Some(key) = key {
            let existing: Option<(String, String)> = tx
                .query_row(
                    "SELECT job_id,fingerprint FROM job_requests WHERE key=?1",
                    [key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db_error)?;
            if let Some((id, old)) = existing {
                if old != fingerprint {
                    return Err(Fault::new(
                        "IDEMPOTENCY_CONFLICT",
                        "job",
                        "This request key was already used with different inputs",
                    ));
                }
                let body: String = tx
                    .query_row("SELECT body FROM jobs WHERE id=?1", [id], |r| r.get(0))
                    .map_err(db_error)?;
                return serde_json::from_str(&body).map_err(db_error);
            }
        }
        let count: u64 = tx
            .query_row(
                "SELECT count(*) FROM jobs WHERE status IN ('queued','running')",
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if count >= 1000 {
            return Err(Fault::new(
                "QUEUE_FULL",
                "job",
                "At most 1000 queued/running jobs are accepted",
            ));
        }
        tx.execute(
            "INSERT INTO jobs VALUES (?1,?2,?3)",
            params![
                job.id,
                job.status.key(),
                serde_json::to_string(&job).map_err(db_error)?
            ],
        )
        .map_err(db_error)?;
        record_event(&tx, "job", &job.id, job.status.key())?;
        if let Some(key) = key {
            tx.execute(
                "INSERT INTO job_requests VALUES (?1,?2,?3)",
                params![key, fingerprint, job.id],
            )
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        Ok(job)
    }
    pub fn update_job<R>(
        &self,
        id: &str,
        update: impl FnOnce(&mut crate::jobs::SavedJob) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
        let mut conn = self.conn.lock().map_err(db_error)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let body: Option<String> = tx
            .query_row("SELECT body FROM jobs WHERE id=?1", [id], |r| r.get(0))
            .optional()
            .map_err(db_error)?;
        let mut job: crate::jobs::SavedJob = serde_json::from_str(
            &body.ok_or_else(|| Fault::new("NOT_FOUND", "job", "Unknown job ID"))?,
        )
        .map_err(db_error)?;
        let before = (
            job.status.clone(),
            job.cancel_requested,
            job.probe_id.clone(),
            job.plan_id.clone(),
            job.task_id.clone(),
            job.batch_id.clone(),
            job.attempts,
        );
        let result = update(&mut job)?;
        let after = (
            job.status.clone(),
            job.cancel_requested,
            job.probe_id.clone(),
            job.plan_id.clone(),
            job.task_id.clone(),
            job.batch_id.clone(),
            job.attempts,
        );
        if before != after {
            record_event(&tx, "job", id, job.status.key())?;
        }
        tx.execute(
            "UPDATE jobs SET status=?2,body=?3 WHERE id=?1",
            params![
                id,
                job.status.key(),
                serde_json::to_string(&job).map_err(db_error)?
            ],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(result)
    }
    pub fn put_probe(&self, probe: &Probe, source: &Source) -> Result<(), Fault> {
        self.conn
            .lock()
            .map_err(db_error)?
            .execute(
                "INSERT INTO probes VALUES (?1,?2,?3)",
                params![
                    probe.id,
                    serde_json::to_string(probe).map_err(db_error)?,
                    serde_json::to_string(source).map_err(db_error)?
                ],
            )
            .map_err(db_error)?;
        Ok(())
    }
    pub fn probe(&self, id: &str) -> Result<(Probe, Source), Fault> {
        let (body, source): (String, String) = self
            .conn
            .lock()
            .map_err(db_error)?
            .query_row("SELECT body,source FROM probes WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(|e| Fault::new("NOT_FOUND", "state", "Probe not found").cause(e))?;
        Ok((
            serde_json::from_str(&body).map_err(db_error)?,
            serde_json::from_str(&source).map_err(db_error)?,
        ))
    }
    pub fn create_task(&self, task: &Task, segments: &[Segment]) -> Result<(), Fault> {
        let mut conn = self.conn.lock().map_err(db_error)?;
        let tx = conn.transaction().map_err(db_error)?;
        tx.execute(
            "INSERT INTO tasks VALUES (?1,?2)",
            params![task.id, serde_json::to_string(task).map_err(db_error)?],
        )
        .map_err(db_error)?;
        record_event(&tx, "task", &task.id, task.status.key())?;
        for s in segments {
            tx.execute(
                "INSERT INTO segments VALUES (?1,?2,?3,?4,?5)",
                params![task.id, s.index, s.start, s.end, s.done],
            )
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)
    }
    pub fn replace_sources(
        &self,
        sources: &[(Probe, Source)],
        document: Option<(&str, &crate::media::Recipe)>,
    ) -> Result<(), Fault> {
        let mut conn = self.conn.lock().map_err(db_error)?;
        let tx = conn.transaction().map_err(db_error)?;
        for (probe, source) in sources {
            let changed = tx
                .execute(
                    "UPDATE probes SET source=?2 WHERE id=?1",
                    params![probe.id, serde_json::to_string(source).map_err(db_error)?],
                )
                .map_err(db_error)?;
            if changed != 1 {
                return Err(db_error("Source disappeared during refresh"));
            }
        }
        if let Some((id, value)) = document {
            tx.execute(
                "INSERT OR REPLACE INTO documents VALUES (?1,?2)",
                params![id, serde_json::to_string(value).map_err(db_error)?],
            )
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)
    }
    pub fn save_task(&self, task: &Task) -> Result<(), Fault> {
        let mut conn = self.conn.lock().map_err(db_error)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let previous: String = tx
            .query_row(
                "SELECT json_extract(body,'$.status') FROM tasks WHERE id=?1",
                [&task.id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        tx.execute(
            "UPDATE tasks SET body=?2 WHERE id=?1",
            params![task.id, serde_json::to_string(task).map_err(db_error)?],
        )
        .map_err(db_error)?;
        if previous != task.status.key() {
            record_event(&tx, "task", &task.id, task.status.key())?;
        }
        tx.commit().map_err(db_error)
    }
    pub fn task(&self, id: &str) -> Result<Task, Fault> {
        let body: String = self
            .conn
            .lock()
            .map_err(db_error)?
            .query_row("SELECT body FROM tasks WHERE id=?1", [id], |r| r.get(0))
            .map_err(|e| Fault::new("NOT_FOUND", "state", "Task not found").cause(e))?;
        serde_json::from_str(&body).map_err(db_error)
    }
    pub fn tasks(&self) -> Result<Vec<Task>, Fault> {
        let conn = self.conn.lock().map_err(db_error)?;
        let mut stmt = conn
            .prepare("SELECT body FROM tasks ORDER BY rowid DESC")
            .map_err(db_error)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_error)?;
        rows.map(|row| serde_json::from_str(&row.map_err(db_error)?).map_err(db_error))
            .collect()
    }
    pub fn segments(&self, id: &str) -> Result<Vec<Segment>, Fault> {
        let conn = self.conn.lock().map_err(db_error)?;
        let mut stmt = conn
            .prepare("SELECT idx,start,end,done FROM segments WHERE task_id=?1 ORDER BY idx")
            .map_err(db_error)?;
        let rows = stmt
            .query_map([id], |r| {
                Ok(Segment {
                    index: r.get(0)?,
                    start: r.get(1)?,
                    end: r.get(2)?,
                    done: r.get(3)?,
                })
            })
            .map_err(db_error)?;
        rows.map(|r| r.map_err(db_error)).collect()
    }
    /// Caller must sync file bytes before recording them as durable.
    pub fn checkpoint(&self, id: &str, s: &Segment) -> Result<(), Fault> {
        self.conn
            .lock()
            .map_err(db_error)?
            .execute(
                "UPDATE segments SET done=?3 WHERE task_id=?1 AND idx=?2",
                params![id, s.index, s.done],
            )
            .map_err(db_error)?;
        Ok(())
    }
}
