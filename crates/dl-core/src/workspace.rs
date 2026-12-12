use crate::{Engine, model::Fault};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};
impl Engine {
    pub fn init_workspace(&self, directory: &Path) -> Result<serde_json::Value, Fault> {
        let directory = std::path::absolute(directory).map_err(|e| Fault::io("workspace", e))?;
        if let Some(parent) = directory.parent() {
            fs::create_dir_all(parent).map_err(|e| Fault::io("workspace", e))?;
        }
        fs::create_dir(&directory).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Fault::new(
                    "OUTPUT_EXISTS",
                    "workspace",
                    "Workspace directory already exists; nothing was overwritten",
                )
            } else {
                Fault::io("workspace", e)
            }
        })?;
        let binary = std::env::current_exe().map_err(|e| Fault::io("workspace", e))?;
        let home = std::path::absolute(&self.store.home).map_err(|e| Fault::io("workspace", e))?;
        let environment = serde_json::json!({"schema_version":"1","binary":binary,"data":home,"capabilities":crate::capabilities(),"automatic_execution":false});
        for child in [
            "sdk",
            "tools",
            "docs",
            "tests",
            "plans",
            "artifacts",
            "logs",
        ] {
            fs::create_dir(directory.join(child)).map_err(|e| Fault::io("workspace", e))?;
        }
        let manifest = serde_json::to_string_pretty(&environment).map_err(|e| {
            Fault::new("STATE_ERROR", "workspace", "Cannot serialize manifest").cause(e)
        })?;
        let files = [
            ("environment.json", manifest.as_str()),
            (
                "sdk/downloader.py",
                include_str!("../../../sdk/python/downloader.py"),
            ),
            ("docs/api.md", include_str!("../../../docs/api.md")),
            ("docs/cloud.md", include_str!("../../../docs/cloud.md")),
            ("docs/media.md", include_str!("../../../docs/media.md")),
            (
                "docs/formal-checks.md",
                include_str!("../../../docs/formal-checks.md"),
            ),
            ("docs/jobs.md", include_str!("../../../docs/jobs.md")),
            ("docs/torrent.md", include_str!("../../../docs/torrent.md")),
            ("docs/gopeed.md", include_str!("../../../docs/gopeed.md")),
            ("docs/sites.md", include_str!("../../../docs/sites.md")),
            (
                "docs/native-site-results.json",
                include_str!("../../../docs/native-site-results.json"),
            ),
            (
                "tools/select_small.py",
                include_str!("../../../examples/select_small.py"),
            ),
            (
                "AGENTS.md",
                "# External tool workspace\n\nThis workspace contains tools, not an autonomous runtime. Read docs/api.md.\nUse the SDK's generic call for any operation, or call the CLI directly.\nStart with capabilities/doctor and ordinary download(url). Write custom tools\nwhen useful; you are not restricted to the provided example workflow.\nDo not log source URLs or headers, install tools silently, overwrite user files,\nor treat queued/probed state as completed downloads. Preserve task IDs on errors.\n",
            ),
            (
                "pyrightconfig.json",
                "{\"extraPaths\":[\"sdk\"],\"pythonVersion\":\"3.10\"}\n",
            ),
            (".gitignore", "artifacts/\nlogs/\n__pycache__/\n.env\n"),
        ];
        for (name, text) in files {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(directory.join(name))
                .map_err(|e| Fault::io("workspace", e))?;
            file.write_all(text.as_bytes())
                .map_err(|e| Fault::io("workspace", e))?;
        }
        Ok(serde_json::json!({"path":directory,"environment":environment,"executed":false}))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspace_never_overwrites() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path().join("state")).unwrap();
        let path = temp.path().join("workspace");
        engine.init_workspace(&path).unwrap();
        assert!(path.join("sdk/downloader.py").exists());
        assert!(path.join("tools/select_small.py").exists());
        assert!(path.join("docs/native-site-results.json").exists());
        fs::write(path.join("mine"), "preserve").unwrap();
        assert_eq!(
            engine.init_workspace(&path).unwrap_err().code,
            "OUTPUT_EXISTS"
        );
        assert_eq!(fs::read_to_string(path.join("mine")).unwrap(), "preserve");
    }
}
