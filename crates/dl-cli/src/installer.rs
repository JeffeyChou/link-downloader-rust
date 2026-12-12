//! Desktop dependency provisioning is explicit. No install hooks in download/serve.
use dl_core::{media, model::Fault};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(any(windows, target_os = "macos"))]
use std::path::PathBuf;
use std::{
    env, fs,
    io::{self, Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

pub fn target() -> String {
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{}-{arch}", env::consts::OS)
}

pub fn format() -> &'static str {
    if cfg!(windows) {
        "exe"
    } else if cfg!(target_os = "macos") {
        "dmg"
    } else if Path::new("/usr/bin/dnf").is_file() && !Path::new("/usr/bin/apt-get").is_file() {
        "rpm"
    } else {
        "deb"
    }
}

pub fn version() -> String {
    let manifest: Value =
        serde_json::from_str(include_str!("../../../gopeed/dl-bridge/manifest.json")).unwrap();
    manifest["version"].as_str().unwrap().to_owned()
}

pub fn io_error(e: io::Error) -> Fault {
    Fault::io("installer", e)
}
fn failure(message: &str) -> Fault {
    Fault::new("DEPENDENCY_MISSING", "installer", message)
}
fn integrity() -> Fault {
    Fault::new(
        "CHECKSUM_MISMATCH",
        "installer",
        "Package integrity check failed. Nothing from this package was installed.",
    )
}
pub fn network(_: reqwest::Error) -> Fault {
    Fault::new(
        "INSTALL_NETWORK",
        "installer",
        "Could not fetch the GitHub release. Check network access and retry.",
    )
}
pub fn client() -> Result<reqwest::Client, Fault> {
    reqwest::Client::builder()
        .https_only(true)
        .user_agent("link-downloader-rust-installer")
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(network)
}
pub fn digest(path: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

// The URL is constructed locally or pinned in dependencies.json. Never follow a
// filename or an executable command supplied by a release response.
pub async fn fetch(dir: &Path, url: &str, expected: &str) -> Result<NamedTempFile, Fault> {
    const MAX: u64 = 256 * 1024 * 1024;
    let mut response = client()?
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(network)?;
    let mut tmp = NamedTempFile::new_in(dir).map_err(io_error)?;
    let mut size = 0;
    let mut hash = Sha256::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        size = u64::checked_add(size, chunk.len() as u64).ok_or_else(integrity)?;
        if size > MAX {
            return Err(integrity());
        }
        tmp.write_all(&chunk).map_err(io_error)?;
        hash.update(chunk);
    }
    if !dl_core::package_allowed(size, format!("{:x}", hash.finalize()) == expected) {
        return Err(integrity());
    }
    Ok(tmp)
}

pub fn publish(tmp: NamedTempFile, path: &Path, expected: &str) -> Result<(), Fault> {
    let size = tmp.as_file().metadata().map_err(io_error)?.len();
    if !dl_core::package_allowed(size, digest(tmp.path()).map_err(io_error)? == expected) {
        return Err(integrity());
    }
    match tmp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(_)
            if path.symlink_metadata().is_ok_and(|m| m.is_file())
                && digest(path).is_ok_and(|s| s == expected) =>
        {
            Ok(())
        }
        Err(_) => Err(Fault::new(
            "OUTPUT_EXISTS",
            "installer",
            "Cannot publish a verified file. Check permissions and existing files.",
        )),
    }
}

fn gopeed_detected() -> bool {
    #[cfg(target_os = "macos")]
    {
        Path::new("/Applications/Gopeed.app/Contents/MacOS/Gopeed").is_file()
            || env::var_os("HOME").is_some_and(|p| {
                PathBuf::from(p)
                    .join("Applications/Gopeed.app/Contents/MacOS/Gopeed")
                    .is_file()
            })
    }
    #[cfg(windows)]
    {
        windows_gopeed().is_some()
            || env::var_os("SystemRoot").is_some_and(|root| {
                Command::new(PathBuf::from(root).join(r"System32\reg.exe"))
                    .args(["query", r"HKCR\gopeed\shell\open\command"])
                    .output()
                    .is_ok_and(|o| o.status.success())
            })
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        [
            "/usr/bin/gopeed",
            "/opt/gopeed/gopeed",
            "/usr/local/bin/gopeed",
            "/usr/share/applications/com.gopeed.Gopeed.desktop",
            "/usr/share/applications/gopeed.desktop",
        ]
        .iter()
        .any(|p| Path::new(p).is_file())
            || Command::new("xdg-mime")
                .args(["query", "default", "x-scheme-handler/gopeed"])
                .output()
                .is_ok_and(|o| {
                    o.status.success()
                        && String::from_utf8_lossy(&o.stdout)
                            .to_lowercase()
                            .contains("gopeed")
                })
    }
}

#[cfg(windows)]
pub fn windows_gopeed() -> Option<PathBuf> {
    [
        ("LOCALAPPDATA", r"Programs\gopeed\gopeed.exe"),
        ("ProgramFiles", r"gopeed\gopeed.exe"),
        ("ProgramFiles(x86)", r"gopeed\gopeed.exe"),
    ]
    .into_iter()
    .filter_map(|(key, suffix)| env::var_os(key).map(|root| PathBuf::from(root).join(suffix)))
    .find(|p| p.is_absolute() && p.is_file())
}

pub async fn doctor(home: &Path, cancel: &CancellationToken) -> Value {
    let mut report = media::doctor(&media::Tools::for_home(home), cancel).await;
    report["gopeed_detected"] = json!(gopeed_detected());
    report["bridge_version"] = json!(version());
    report
}

fn execute(cmd: &mut Command) -> Result<(), Fault> {
    if cmd
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
    {
        Ok(())
    } else {
        Err(failure(
            "Gopeed installation failed or was cancelled. Install Gopeed Desktop 2.0 and retry.",
        ))
    }
}

#[cfg(target_os = "macos")]
fn install_desktop(file: &Path) -> Result<(), Fault> {
    let apps = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| failure("Missing HOME"))?
        .join("Applications");
    fs::create_dir_all(&apps).map_err(io_error)?;
    let dest = apps.join("Gopeed.app");
    let staging = tempfile::tempdir_in(&apps).map_err(io_error)?;
    let mount = staging.path().join("image");
    let pending = staging.path().join("Gopeed.app");
    execute(
        Command::new("/usr/bin/hdiutil")
            .args(["attach", "-readonly", "-nobrowse", "-mountpoint"])
            .arg(&mount)
            .arg(file),
    )?;
    let copied = execute(
        Command::new("/usr/bin/ditto")
            .arg(mount.join("Gopeed.app"))
            .arg(&pending),
    );
    execute(Command::new("/usr/bin/hdiutil").arg("detach").arg(&mount))?;
    copied?;
    if dest.symlink_metadata().is_ok() || !pending.join("Contents/MacOS/Gopeed").is_file() {
        return Err(failure("Check ~/Applications/Gopeed.app before retrying."));
    }
    fs::rename(pending, dest).map_err(io_error)
}

#[cfg(windows)]
fn install_desktop(file: &Path) -> Result<(), Fault> {
    execute(Command::new(file).args(["/SP-", "/SILENT", "/NORESTART", "/NOCLOSEAPPLICATIONS"]))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn install_desktop(file: &Path) -> Result<(), Fault> {
    let manager = if format() == "deb" {
        "/usr/bin/apt-get"
    } else {
        "/usr/bin/dnf"
    };
    if !Path::new(manager).is_file() {
        return Err(failure(
            "Install Gopeed Desktop manually on this distribution.",
        ));
    }
    // Elevate only the OS package manager and keep the companion unprivileged.
    let mut cmd = Command::new("/usr/bin/sudo");
    cmd.args([manager, "install", "-y"]);
    if format() == "deb" {
        cmd.arg("--no-remove");
    }
    execute(cmd.arg(file))
}

fn extract_ffmpeg(zip: NamedTempFile, dir: &Path) -> Result<NamedTempFile, Fault> {
    let mut archive =
        zip::ZipArchive::new(zip.reopen().map_err(io_error)?).map_err(|_| integrity())?;
    let entry = archive
        .by_name(&format!("ffmpeg{}", env::consts::EXE_SUFFIX))
        .map_err(|_| integrity())?;
    let mut tmp = NamedTempFile::new_in(dir).map_err(io_error)?;
    io::copy(&mut entry.take(256 * 1024 * 1024), &mut tmp).map_err(io_error)?;
    Ok(tmp)
}

async fn install_one(home: &Path, name: &str, pin: &Value) -> Result<(), Fault> {
    let url = pin["url"]
        .as_str()
        .ok_or_else(|| failure("No dependency package available for this platform."))?;
    let sha = pin["sha256"].as_str().ok_or_else(integrity)?;
    eprintln!("正在下载并校验 / Downloading and verifying {name}…");
    let temp = tempfile::tempdir_in(home).map_err(io_error)?;
    let package = fetch(temp.path(), url, sha).await?;
    if name == "Gopeed" {
        let path = temp.path().join(format!("Gopeed.{}", format()));
        publish(package, &path, sha)?;
        install_desktop(&path)?;
        if !gopeed_detected() {
            return Err(failure("Cannot locate Gopeed Desktop after installation."));
        }
    } else {
        let path = media::managed_tool(home, name);
        let exe = if name == "ffmpeg" {
            extract_ffmpeg(package, temp.path())?
        } else {
            package
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            exe.as_file()
                .set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(io_error)?;
        }
        fs::create_dir_all(path.parent().unwrap()).map_err(io_error)?;
        publish(exe, &path, pin["executable_sha256"].as_str().unwrap_or(sha))?;
    }
    Ok(())
}

pub async fn provision(home: &Path, media_only: bool) -> Result<Value, Fault> {
    let all: Value = serde_json::from_str(include_str!("dependencies.json")).unwrap();
    let pins = &all[target()];
    let cancel = CancellationToken::new();
    // Validate a previously installed private tool before running it. Do not
    // redownload or overwrite an unexpected file, even if it reports a version.
    for name in ["yt-dlp", "ffmpeg"] {
        let path = media::managed_tool(home, name);
        if path.try_exists().map_err(io_error)?
            && env::var_os(if name == "yt-dlp" {
                "DL_YTDLP"
            } else {
                "DL_FFMPEG"
            })
            .is_none()
        {
            let expected = pins[name]["executable_sha256"]
                .as_str()
                .or_else(|| pins[name]["sha256"].as_str());
            if !path.symlink_metadata().is_ok_and(|m| m.is_file())
                || Some(digest(&path).map_err(io_error)?.as_str()) != expected
            {
                return Err(integrity());
            }
        }
    }
    let before = doctor(home, &cancel).await;
    let mut installed = Vec::new();
    for (name, key) in [("yt-dlp", "DL_YTDLP"), ("ffmpeg", "DL_FFMPEG")] {
        if before["tools"][name]["available"] == true {
            continue;
        }
        if env::var_os(key).is_some() {
            return Err(failure(&format!("Fix or unset {key} before installing.")));
        }
        if media::managed_tool(home, name).exists() {
            return Err(failure(&format!(
                "Verified {name} failed its version check. Check executable permissions or use {key}."
            )));
        }
        install_one(home, name, &pins[name]).await?;
        installed.push(name);
    }
    if !media_only && before["gopeed_detected"] != true {
        install_one(home, "Gopeed", &pins[format()]).await?;
        installed.push("Gopeed");
    }
    let mut after = if installed.is_empty() {
        before
    } else {
        doctor(home, &cancel).await
    };
    for name in ["yt-dlp", "ffmpeg"] {
        if after["tools"][name]["available"] != true {
            return Err(failure(&format!(
                "{name} failed its version check. Run dl doctor."
            )));
        }
    }
    after["installed"] = json!(installed);
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "downloads and executes the pinned standalone media adapters"]
    async fn real_media_install() {
        let home = tempfile::tempdir().unwrap();
        let all: Value = serde_json::from_str(include_str!("dependencies.json")).unwrap();
        for name in ["yt-dlp", "ffmpeg"] {
            install_one(home.path(), name, &all[target()][name])
                .await
                .unwrap();
        }
        let after = provision(home.path(), true).await.unwrap();
        assert_eq!(after["installed"], json!([]));
        assert_eq!(after["tools"]["yt-dlp"]["available"], true);
        assert_eq!(after["tools"]["ffmpeg"]["available"], true);
    }
    #[test]
    fn reject_corruption_and_preserve_existing_files() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tool");
        let tmp = || {
            let mut f = NamedTempFile::new_in(root.path()).unwrap();
            f.write_all(b"candidate").unwrap();
            f
        };
        let hash = digest(tmp().path()).unwrap();
        assert!(publish(tmp(), &dest, "wrong").is_err());
        assert!(!dest.exists());
        publish(tmp(), &dest, &hash).unwrap();
        publish(tmp(), &dest, &hash).unwrap();
        fs::write(&dest, b"existing").unwrap();
        assert!(publish(tmp(), &dest, &hash).is_err());
        assert_eq!(fs::read(dest).unwrap(), b"existing");
    }
}
