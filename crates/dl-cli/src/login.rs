use dl_core::{Engine, auth::LoginSession, browser, model::Fault, pan::pan123, passport::Passport};
use std::{
    io::{IsTerminal, Write},
    path::Path,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

enum Session {
    Quark(LoginSession),
    Passport(Passport),
    Pan123(pan123::Qr),
}
fn render(content: &str, path: Option<&Path>) -> Result<(), Fault> {
    let qr = qrcode::QrCode::new(content)
        .map_err(|_| Fault::new("QR_ERROR", "login", "Could not render provider QR"))?;
    if let Some(path) = path {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| Fault::io("login", e))?;
        qr.render::<image::Luma<u8>>()
            .quiet_zone(true)
            .module_dimensions(6, 6)
            .build()
            .write_to(tmp.as_file_mut(), image::ImageFormat::Png)
            .map_err(|_| Fault::new("QR_ERROR", "login", "Could not encode QR PNG"))?;
        tmp.persist_noclobber(path).map_err(|e| {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                Fault::new(
                    "OUTPUT_EXISTS",
                    "login",
                    "QR path is occupied. Start a fresh login with a new path",
                )
            } else {
                Fault::io("login", e.error)
            }
        })?;
        return Ok(());
    }
    eprintln!(
        "\x1b[30;47m{}\x1b[0m",
        qr.render::<qrcode::render::unicode::Dense1x2>()
            .quiet_zone(true)
            .build()
    );
    std::io::stderr().flush().map_err(|e| Fault::io("login", e))
}
pub async fn run(
    engine: &Engine,
    site: &str,
    visible: bool,
    path: Option<&Path>,
    qr_file: Option<&Path>,
    cancel: CancellationToken,
) -> Result<serde_json::Value, Fault> {
    let target;
    let engine = if site == "quark" {
        target = engine.quark_login_target()?;
        &target
    } else {
        engine
    };
    let status = engine.site_session_status(site)?;
    let site = status["site"].as_str().expect("canonical site");
    let fallback = status["browser_command"]
        .as_str()
        .unwrap_or("dl account status");
    let browser_only = matches!(site, "x" | "instagram" | "youtube");
    if !visible && !browser_only && qr_file.is_none() && !std::io::stderr().is_terminal() {
        return Err(Fault::new(
            "TTY_REQUIRED",
            "login",
            "Run QR login with stderr attached to a terminal or specify --qr-file NEW.png",
        ));
    }
    if visible
        || matches!(
            site,
            "x" | "instagram" | "youtube" | "douyin" | "xiaohongshu" | "wechat"
        )
    {
        let exe = browser::find_browser(path)?;
        if !visible && !browser_only {
            eprintln!("请扫描终端中的登录二维码。备用方式：{fallback}");
        }
        engine
            .login_browser(
                site,
                &exe,
                !visible && !matches!(site, "x" | "instagram" | "youtube"),
                |qr| render(qr, qr_file),
                cancel,
            )
            .await?;
    } else {
        let result = async {
            let session = match site {
                "123" => Session::Pan123(pan123::Qr::start().await?),
                "quark" => Session::Quark(LoginSession::start(&cancel).await?),
                "baidu" | "bilibili" => Session::Passport(Passport::start(site).await?),
                _ => {
                    return Err(Fault::new(
                        "INVALID_ARGUMENT",
                        "login",
                        "Unknown login site",
                    ));
                }
            };
            let qr = match &session {
                Session::Quark(s) => &s.qr_url,
                Session::Pan123(s) => &s.url,
                Session::Passport(s) => &s.qr,
            };
            eprintln!("请用对应 App 扫码并确认。备用方式：{fallback}");
            render(qr, qr_file)?;
            loop {
                if match &session {
                    Session::Quark(s) => s.poll(engine, &cancel).await?,
                    Session::Pan123(s) => s.poll(engine).await?,
                    Session::Passport(s) => s.poll(engine).await?,
                } {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        };
        tokio::select! {biased; _=cancel.cancelled()=>return Err(Fault::cancelled()),r=tokio::time::timeout(Duration::from_secs(300),result)=>r.map_err(|_|Fault::new("QR_EXPIRED","login","Login timed out; run login again"))??}
    }
    Ok(
        serde_json::json!({"site":site,"session_saved":true,"method":if visible || browser_only{"browser"}else{"qr"}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qr_png_is_an_image_and_never_replaces_an_existing_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qr.png");
        render("https://example.test/login", Some(&path)).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(
            render("another", Some(&path)).unwrap_err().code,
            "OUTPUT_EXISTS"
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}
