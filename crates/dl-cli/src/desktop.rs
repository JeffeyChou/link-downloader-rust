//! Desktop-only installation. The scheme handoff contains a directory, never credentials.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use dl_core::model::Fault;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn io_error(error: io::Error) -> Fault {
    Fault::io("gopeed", error)
}

fn conflict() -> Fault {
    Fault::new(
        "OUTPUT_EXISTS",
        "gopeed",
        "Existing login item differs. Check it before using gopeed disable-autostart.",
    )
}

pub fn private_copy(home: &Path, source: &Path) -> Result<PathBuf, Fault> {
    // A running Windows image cannot be replaced. Address immutable copies by content.
    fn digest(path: &Path) -> io::Result<[u8; 32]> {
        let mut hash = Sha256::new();
        io::copy(&mut fs::File::open(path)?, &mut hash)?;
        Ok(hash.finalize().into())
    }
    let expected = digest(source).map_err(io_error)?;
    let id = u64::from_be_bytes(expected[..8].try_into().unwrap());
    let dir = home.join("bin").join(format!("{id:016x}"));
    let dest = dir.join(format!("dl{}", std::env::consts::EXE_SUFFIX));
    let identical = || {
        dest.symlink_metadata().is_ok_and(|m| m.is_file()) && digest(&dest).ok() == Some(expected)
    };
    if identical() {
        return Ok(dest);
    }
    fs::create_dir_all(&dir).map_err(io_error)?;
    let tmp = tempfile::NamedTempFile::new_in(&dir).map_err(io_error)?;
    fs::copy(source, tmp.path()).map_err(io_error)?;
    if digest(tmp.path()).map_err(io_error)? != expected {
        return Err(Fault::new(
            "STATE_ERROR",
            "gopeed",
            "Companion changed during installation",
        ));
    }
    if let Err(e) = tmp.persist_noclobber(&dest)
        && !identical()
    {
        return Err(io_error(e.error));
    }
    Ok(dest)
}

fn install_uri(folder: &Path) -> Option<String> {
    let params = json!({"url":folder.to_str()?, "devMode":true});
    let payload = URL_SAFE_NO_PAD.encode(params.to_string());
    Some(format!("gopeed:///extension?params={payload}"))
}

pub fn open_extension(folder: &Path) -> bool {
    let Some(uri) = install_uri(folder) else {
        return false;
    };
    #[cfg(target_os = "macos")]
    let mut launch = {
        let mut c = Command::new("/usr/bin/open");
        if let Ok(home) = absolute_env("HOME")
            && home.join("Applications/Gopeed.app").is_dir()
            && !Path::new("/Applications/Gopeed.app").is_dir()
        {
            c.arg("-a").arg(home.join("Applications/Gopeed.app"));
        } else {
            c.args(["-b", "com.gopeed.gopeed"]);
        }
        c
    };
    #[cfg(windows)]
    let mut launch = {
        if let Some(path) = crate::installer::windows_gopeed() {
            Command::new(path)
        } else {
            let Ok(root) = absolute_env("SystemRoot") else {
                return false;
            };
            let mut c = Command::new(root.join(r"System32\rundll32.exe"));
            c.arg("url.dll,FileProtocolHandler");
            c
        }
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut launch = Command::new("xdg-open");
    // xdg-open can stay attached to the app until it closes.
    let Ok(mut child) = launch
        .arg(uri)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => (),
            Err(_) => return false,
        }
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    true
}

pub fn ask_replace() -> bool {
    ask(
        "服务正在运行。确认下载已结束，停止旧服务并重设自启？ / Finished downloading? Replace service and reset startup? [y/N] ",
    )
}
pub fn ask_startup() -> bool {
    ask("登录桌面时自动启动下载服务？ / Start at sign-in? [y/N] ")
}
fn ask(message: &str) -> bool {
    if !io::stdin().is_terminal() {
        return false;
    }
    print!("{message}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    io::stdin().read_line(&mut line).is_ok()
        && matches!(
            line.trim().to_ascii_lowercase().as_str(),
            "y" | "yes" | "是"
        )
}

pub fn report(result: &Value) {
    println!(
        "✓ 下载服务正在运行 / Companion running  {}",
        result["endpoint"].as_str().unwrap_or_default()
    );
    if result.get("dependencies").is_some() {
        println!("✓ 已检测到 Gopeed，媒体工具可用 / Gopeed detected, yt-dlp and FFmpeg ready");
    }
    if result.get("login_item").is_some() {
        println!("✓ 已启用登录自启 / Starts at sign-in");
    }
    if let Some(err) = result.get("startup_error") {
        println!(
            "登录自启未设置 / Could not configure startup. {}",
            err["message"].as_str().unwrap_or_default()
        );
    }
    if result["open_requested"] == true {
        println!("已请求 Gopeed 安装扩展。看到 dl bridge 后即可粘贴链接。");
        println!("Installation requested. Once dl bridge appears in Gopeed, paste a link.");
    }
    if result["open_failed"] == true {
        println!("未能打开 Gopeed，请确认已安装桌面版。 / Could not open Gopeed Desktop.");
    }
    if result["reused_running"] == true {
        println!("已复用正在运行的服务。升级前请先完成下载并停止旧服务。");
        println!("Service reused. To upgrade, finish downloads and stop the old service first.");
    }
    println!("若未出现扩展，在 Gopeed 的扩展页从以下文件夹安装。目录含令牌，请勿分享。");
    println!(
        "找不到文件夹选项时，连续点击安装按钮五次。 / Click Install five times to reveal the folder option."
    );
    println!("If needed, use Extensions → Install from folder. Keep this folder private.");
    println!(
        "{}",
        result["extension_folder"].as_str().unwrap_or_default()
    );
}

fn absolute_env(key: &str) -> Result<PathBuf, Fault> {
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| {
            Fault::new(
                "INVALID_ARGUMENT",
                "gopeed",
                &format!("Missing absolute {key}"),
            )
        })
}

pub fn login_item(state: &Path, port: u16, exe: Option<&Path>) -> Result<PathBuf, Fault> {
    let digest = Sha256::digest(state.as_os_str().as_encoded_bytes());
    let label = format!(
        "local.downloader-rust.gopeed.{port}.{}",
        &format!("{digest:x}")[..12]
    );
    platform_login_item(state, port, exe, &label)
}

#[cfg(not(windows))]
fn platform_login_item(
    state: &Path,
    port: u16,
    exe: Option<&Path>,
    label: &str,
) -> Result<PathBuf, Fault> {
    #[cfg(target_os = "macos")]
    let (path, marker) = (
        absolute_env("HOME")?
            .join("Library/LaunchAgents")
            .join(format!("{label}.plist")),
        format!("<!-- generated by dl for {label} -->"),
    );
    #[cfg(not(target_os = "macos"))]
    let (path, marker) = (
        absolute_env("XDG_CONFIG_HOME")
            .or_else(|_| absolute_env("HOME").map(|p| p.join(".config")))?
            .join("autostart")
            .join(format!("{label}.desktop")),
        format!("# generated by dl for {label}"),
    );
    let old = match fs::read_to_string(&path) {
        Ok(s) if s.lines().any(|line| line == marker) => Some(s),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        _ => return Err(conflict()),
    };
    let Some(exe) = exe else {
        if old.is_some() {
            fs::remove_file(&path).map_err(io_error)?;
        }
        return Ok(path);
    };
    let utf8 = |p: &Path| {
        p.to_str()
            .filter(|s| !s.chars().any(char::is_control))
            .map(str::to_owned)
            .ok_or_else(|| {
                Fault::new(
                    "INVALID_ARGUMENT",
                    "gopeed",
                    "Login paths require printable UTF-8",
                )
            })
    };
    let executable = utf8(exe)?;
    let state = utf8(state)?;
    #[cfg(target_os = "macos")]
    let contents = plist(&executable, &state, port, label, &marker);
    #[cfg(not(target_os = "macos"))]
    let contents = desktop_entry(&executable, &state, port, &marker);
    if let Some(old) = old {
        return if old == contents {
            Ok(path)
        } else {
            Err(conflict())
        };
    }
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir).map_err(io_error)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io_error)?;
    tmp.write_all(contents.as_bytes()).map_err(io_error)?;
    tmp.persist_noclobber(&path)
        .map_err(|e| io_error(e.error))?;
    Ok(path)
}

#[cfg(any(test, not(any(windows, target_os = "macos"))))]
fn desktop_entry(exe: &str, state: &str, port: u16, marker: &str) -> String {
    // Desktop Entry Exec has two escaping layers plus percent field codes.
    fn quote(arg: &str) -> String {
        let mut out = String::from("\"");
        for c in arg.chars() {
            match c {
                '%' => out.push('%'),
                '\\' | '"' | '$' | '\x60' => out.push_str("\\\\"),
                _ => (),
            }
            if c == '\\' {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        out
    }
    format!(
        "[Desktop Entry]\n{marker}\nType=Application\nName=Gopeed dl bridge\nTerminal=false\nExec={} --data {} serve --port {port}\n",
        quote(exe),
        quote(state)
    )
}

#[cfg(target_os = "macos")]
fn plist(exe: &str, state: &str, port: u16, label: &str, marker: &str) -> String {
    fn xml(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
    let executable = xml(exe);
    let state = xml(state);
    let mut env = String::new();
    for k in [
        "PATH",
        "DL_YTDLP",
        "DL_FFMPEG",
        "DL_GALLERY_DL",
        "DL_BROWSER",
    ] {
        if let Ok(value) = std::env::var(k) {
            env.push_str(&format!("<key>{k}</key><string>{}</string>", xml(&value)))
        }
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
{marker}
<plist version="1.0"><dict><key>Label</key><string>{label}</string>
<key>ProgramArguments</key><array><string>{executable}</string><string>--data</string><string>{state}</string><string>serve</string><string>--port</string><string>{port}</string></array>
<key>RunAtLoad</key><true/><key>EnvironmentVariables</key><dict>{env}</dict></dict></plist>"#
    )
}

#[cfg(windows)]
fn platform_login_item(
    state: &Path,
    port: u16,
    exe: Option<&Path>,
    label: &str,
) -> Result<PathBuf, Fault> {
    let dir = absolute_env("APPDATA")?.join(r"Microsoft\Windows\Start Menu\Programs\Startup");
    let path = dir.join(format!("{label}.lnk"));
    if exe.is_none() && !path.try_exists().map_err(io_error)? {
        return Ok(path);
    }
    // A minimized shortcut launches setup, which detaches serve and exits. Never
    // interpolate a filename in PowerShell source or overwrite an existing link.
    let script = r#"
$ErrorActionPreference = 'Stop'
$shell = New-Object -ComObject WScript.Shell
if (!$env:DL_EXE_PATH) {
    $link = $shell.CreateShortcut($env:DL_LINK)
    if ($link.Description -cne $env:DL_LABEL) { exit 2 }
    [IO.File]::Delete($env:DL_LINK)
    exit 0
}
$pending = $shell.CreateShortcut($env:DL_TMP_LINK)
$pending.TargetPath = $env:DL_EXE_PATH
$pending.Arguments = $env:DL_ARGS
$pending.Description = $env:DL_LABEL
$pending.WindowStyle = 7
$pending.Save()
# The shell can expand 8.3 names in TargetPath. Compare two persisted
# shortcuts through the same API, not a round-tripped path to the input.
if (Test-Path -LiteralPath $env:DL_LINK) {
    $expected = $shell.CreateShortcut($env:DL_TMP_LINK)
    $link = $shell.CreateShortcut($env:DL_LINK)
    if ($link.Description -cne $env:DL_LABEL) { exit 2 }
    if ($link.TargetPath -ine $expected.TargetPath) { exit 3 }
    if ($link.Arguments -cne $expected.Arguments) { exit 4 }
    exit 0
}
[IO.File]::Move($env:DL_TMP_LINK, $env:DL_LINK)
"#;
    fs::create_dir_all(&dir).map_err(io_error)?;
    let temp = tempfile::tempdir_in(&dir).map_err(io_error)?;
    let status = Command::new(
        absolute_env("SystemRoot")?.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    )
    .args(["-NoProfile", "-NonInteractive", "-Command", script])
    .env("DL_LINK", &path)
    .env("DL_LABEL", label)
    .env("DL_TMP_LINK", temp.path().join("new.lnk"))
    .env("DL_EXE_PATH", exe.unwrap_or(Path::new("")))
    .env(
        "DL_ARGS",
        format!("--data \"{}\" gopeed setup --port {port}", state.display()),
    )
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .map_err(io_error)?;
    match status.code() {
        Some(0) => Ok(path),
        Some(2..=4) => Err(conflict()),
        _ => Err(Fault::new(
            "STARTUP_FAILED",
            "gopeed",
            "Could not manage the Windows Startup shortcut",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_only_hands_off_the_utf8_folder() {
        let path = Path::new("C:\\用户\\path + #&%\\gopeed-extension-test");
        let uri = install_uri(path).unwrap();
        let payload = uri.strip_prefix("gopeed:///extension?params=").unwrap();
        assert!(
            payload
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        );
        let decoded: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap();
        assert_eq!(decoded, json!({"url":path,"devMode":true}));
    }

    #[test]
    fn desktop_exec_escapes_field_codes_and_quotes() {
        let entry = desktop_entry("/dir x/100%/dl", "/a\"$\\b", 9631, "# test");
        assert!(entry.ends_with(
            "Exec=\"/dir x/100%%/dl\" --data \"/a\\\\\"\\\\$\\\\\\\\b\" serve --port 9631\n"
        ));
    }

    #[test]
    fn private_copy_reuses_only_unchanged_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::write(&source, b"initial").unwrap();
        let copy = private_copy(dir.path(), &source).unwrap();
        assert_eq!(copy, private_copy(dir.path(), &source).unwrap());
        fs::write(&copy, b"modified").unwrap();
        assert!(private_copy(dir.path(), &source).is_err());
        fs::write(&source, b"new").unwrap();
        assert_ne!(copy, private_copy(dir.path(), &source).unwrap());
        assert_eq!(fs::read(copy).unwrap(), b"modified");
    }
}
