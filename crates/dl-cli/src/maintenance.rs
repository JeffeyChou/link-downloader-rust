//! Native updates go through a verified platform installer. Never replace a running image.
use crate::installer::{self, io_error};
use dl_core::model::Fault;
use semver::Version;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

const REPO: &str = "JeffeyChou/link-downloader-rust";
fn invalid() -> Fault {
    Fault::new(
        "INVALID_RELEASE",
        "installer",
        "Missing or invalid stable release metadata for this platform.",
    )
}

fn newer(current: &str, tag: &str) -> Result<Option<Version>, Fault> {
    let latest = Version::parse(tag.strip_prefix("dl-bridge-v").ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    if !latest.pre.is_empty() || !latest.build.is_empty() {
        return Err(invalid());
    }
    Ok((latest > Version::parse(current).map_err(|_| invalid())?).then_some(latest))
}

pub async fn update(home: &Path, check: bool, no_open: bool) -> Result<Value, Fault> {
    let mut response = installer::client()?
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases/latest"
        ))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(installer::network)?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(installer::network)? {
        if data.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err(invalid());
        }
        data.extend_from_slice(&chunk);
    }
    let release: Value = serde_json::from_slice(&data).map_err(|_| invalid())?;
    let current = installer::version();
    let tag = release["tag_name"].as_str().ok_or_else(invalid)?;
    let latest = newer(&current, tag)?;
    let mut result = json!({"current":current,"latest":tag,"update_available":latest.is_some()});
    let Some(version) = latest else {
        return Ok(result);
    };
    let name = format!(
        "dl-bridge-{version}-{}.{}",
        installer::target(),
        installer::format()
    );
    let hash = release["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|a| a["name"] == name))
        .and_then(|a| a["digest"].as_str())
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(invalid)?;
    let url = format!("https://github.com/{REPO}/releases/download/{tag}/{name}");
    result["url"] = json!(url);
    if !check {
        let dir = home.join("updates");
        fs::create_dir_all(&dir).map_err(io_error)?;
        let path = dir.join(name);
        let tmp = installer::fetch(&dir, &url, hash).await?;
        installer::publish(tmp, &path, hash)?;
        result["installer"] = json!(path);
        #[cfg(target_os = "macos")]
        let mut cmd = Command::new("/usr/bin/open");
        #[cfg(windows)]
        let mut cmd = Command::new(&path);
        #[cfg(not(any(windows, target_os = "macos")))]
        let mut cmd = Command::new("xdg-open");
        #[cfg(not(windows))]
        let cmd = cmd.arg(&path);
        result["open_requested"] = json!(
            !no_open
                && cmd
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .is_ok()
        );
    }
    Ok(result)
}

fn directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
}
fn regular(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}
fn unchanged(path: &Path, paired: bool) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let mut hash = Sha256::new();
    let files = if paired {
        vec!["index.js", "discover.js", "manifest.json"]
    } else {
        vec![if cfg!(windows) { "dl.exe" } else { "dl" }]
    };
    if !directory(path) || fs::read_dir(path).map_or(true, |e| e.count() != files.len()) {
        return false;
    }
    for file in files {
        let file = path.join(file);
        if !regular(&file) {
            return false;
        }
        let Ok(mut input) = fs::File::open(file) else {
            return false;
        };
        if std::io::copy(&mut input, &mut hash).is_err() {
            return false;
        }
    }
    let prefix = if paired { "gopeed-extension-" } else { "" };
    name == format!("{prefix}{}", &format!("{:x}", hash.finalize())[..16])
}

/// Only delete exact, unmodified, content-addressed entries in this port's
/// private installation root. Never recursively remove an arbitrary directory.
pub fn cleanup(root: &Path) -> Result<Value, Fault> {
    let mut removed = 0;
    let mut retained = 0;
    if !root.try_exists().map_err(io_error)? {
        return Ok(json!({"removed":0,"retained":0}));
    }
    if !directory(root) {
        return Err(Fault::new(
            "STATE_ERROR",
            "installer",
            "Unexpected install root",
        ));
    }
    for (base, paired) in [(root.join("bin"), false), (root.to_owned(), true)] {
        if !directory(&base) {
            continue;
        }
        for entry in fs::read_dir(&base).map_err(io_error)? {
            let path = entry.map_err(io_error)?.path();
            if paired && path == root.join("bin") {
                continue;
            }
            if !unchanged(&path, paired) {
                retained += 1;
                continue;
            }
            if paired {
                for name in ["index.js", "discover.js", "manifest.json"] {
                    fs::remove_file(path.join(name)).map_err(io_error)?;
                }
            } else if fs::remove_file(path.join(if cfg!(windows) { "dl.exe" } else { "dl" }))
                .is_err()
            {
                retained += 1;
                continue;
            }
            fs::remove_dir(&path).map_err(io_error)?;
            removed += 1;
        }
        let _ = fs::remove_dir(base);
    }
    Ok(
        json!({"removed":removed,"retained":retained,"instructions":"Remove dl bridge from Gopeed. Profile, downloads and shared media tools were kept."}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unstable_or_untrusted_names() {
        for tag in [
            "v2.0.0",
            "dl-bridge-v2.0.0-beta",
            "dl-bridge-v2.0.0+build",
            "dl-bridge-v1.1.1/other",
        ] {
            assert!(newer("1.0.0", tag).is_err());
        }
        assert!(newer("0.9.0", "dl-bridge-v0.10.0").unwrap().is_some());
        assert!(newer("1.0.0", "dl-bridge-v0.9.0").unwrap().is_none());
    }
    #[test]
    fn cleanup_preserves_modified_files() {
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join("original");
        let root = home.path().join("install");
        fs::write(&source, b"first").unwrap();
        let changed = crate::desktop::private_copy(&root, &source).unwrap();
        fs::write(&changed, b"edited").unwrap();
        fs::write(&source, b"second").unwrap();
        let clean = crate::desktop::private_copy(&root, &source).unwrap();
        assert_eq!(cleanup(&root).unwrap()["removed"], 1);
        assert!(!clean.exists());
        assert!(changed.exists());
        assert!(source.exists());
    }
}
