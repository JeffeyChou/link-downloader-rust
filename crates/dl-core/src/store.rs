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
        let conn = Connection::open(&path).map_err(db_error)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(db_error)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
          CREATE TABLE IF NOT EXISTS probes(id TEXT PRIMARY KEY, body TEXT NOT NULL, source TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS tasks(id TEXT PRIMARY KEY, body TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS documents(id TEXT PRIMARY KEY, body TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS segments(task_id TEXT, idx INTEGER, start INTEGER, end INTEGER, done INTEGER, PRIMARY KEY(task_id,idx));").map_err(db_error)?;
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
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.home.join("writer.lock"))
            .map_err(|e| Fault::io("state", e))?;
        FileExt::try_lock_exclusive(&file).map_err(|_| {
            Fault::new(
                "BUSY",
                "state",
                "Another operation is mutating this data directory",
            )
        })?;
        Ok(Guard(file))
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
        self.conn
            .lock()
            .map_err(db_error)?
            .execute(
                "UPDATE tasks SET body=?2 WHERE id=?1",
                params![task.id, serde_json::to_string(task).map_err(db_error)?],
            )
            .map_err(db_error)?;
        Ok(())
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
