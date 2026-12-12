use crate::{GopeedControl, desktop, serve, workers};
use dl_core::{Engine, model::Fault};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

fn paired_folder(home: &Path, endpoint: &str, token: &str) -> Result<PathBuf, Fault> {
    let js = include_bytes!("../../../gopeed/dl-bridge/index.js");
    let discover = include_bytes!("../../../gopeed/dl-bridge/discover.js");
    let mut m: Value =
        serde_json::from_str(include_str!("../../../gopeed/dl-bridge/manifest.json"))
            .expect("extension manifest");
    for setting in m["settings"].as_array_mut().unwrap() {
        if setting["name"] == "token" {
            setting["value"] = json!(token)
        }
        if setting["name"] == "endpoint" {
            setting["value"] = json!(endpoint)
        }
    }
    let manifest = serde_json::to_vec_pretty(&m).unwrap();
    let mut h = Sha256::new();
    h.update(js);
    h.update(discover);
    h.update(&manifest);
    let path = home.join(format!(
        "gopeed-extension-{}",
        &format!("{:x}", h.finalize())[..16]
    ));
    let identical = || {
        std::fs::read(path.join("manifest.json")).is_ok_and(|b| b == manifest)
            && std::fs::read(path.join("discover.js")).is_ok_and(|b| b == discover)
            && std::fs::read(path.join("index.js")).is_ok_and(|b| b == js)
    };
    if identical() {
        return Ok(path);
    }
    if path.exists() {
        return Err(Fault::new(
            "OUTPUT_EXISTS",
            "gopeed",
            "Paired extension directory was modified; move it aside before setup",
        ));
    }
    let temp = tempfile::tempdir_in(home).map_err(|e| Fault::io("gopeed", e))?;
    for (name, data) in [
        ("index.js", js.as_slice()),
        ("discover.js", discover.as_slice()),
        ("manifest.json", manifest.as_slice()),
    ] {
        std::fs::write(temp.path().join(name), data).map_err(|e| Fault::io("gopeed", e))?;
    }
    if let Err(e) = std::fs::rename(temp.path(), &path)
        && !identical()
    {
        return Err(Fault::io("gopeed", e));
    }
    Ok(path)
}
pub async fn run(home: PathBuf, command: GopeedControl) -> Result<Value, Fault> {
    let engine = Engine::open(&home)?;
    let home = engine.data_dir();
    let token = serve::token(home)?;
    let port = match command {
        GopeedControl::Status { port }
        | GopeedControl::Setup { port, .. }
        | GopeedControl::Stop { port }
        | GopeedControl::Install { port, .. }
        | GopeedControl::DisableAutostart { port } => port,
    };
    if port == 0 {
        return Err(Fault::new(
            "INVALID_ARGUMENT",
            "gopeed",
            "Choose a fixed loopback port",
        ));
    }
    if matches!(command, GopeedControl::DisableAutostart { .. }) {
        let file = desktop::login_item(home, port, None)?;
        return Ok(json!({"removed_login_item":file}));
    }
    let endpoint = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| Fault::network("gopeed", e))?;
    let ready = || async {
        // Windows can retry a refused connection beyond the HTTP deadline.
        // Binding an unused loopback port avoids reporting a timeout as a
        // conflicting service. Never infer a valid pairing from a bind error.
        #[cfg(windows)]
        if std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok() {
            return Ok(false);
        }
        match client.get(format!("{endpoint}/v1/health")).send().await {
            Err(e) if e.is_connect() => return Ok(false),
            Ok(r) => {
                if r.json::<Value>().await.ok().is_some_and(|v| {
                    v["bridge_protocol"] == 2 && v["pairing"] == serve::pairing_id(&token)
                }) {
                    return Ok(true);
                }
            }
            Err(_) => {}
        }
        Err(Fault::new(
            "PORT_IN_USE",
            "gopeed",
            "Another service or bridge version uses this port; stop it or choose another port",
        ))
    };
    let running = ready().await?;
    if matches!(command, GopeedControl::Status { .. }) {
        let transfers = if running {
            client
                .get(format!("{endpoint}/v1/gopeed/transfers"))
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|e| Fault::network("gopeed", e))?
                .json::<Value>()
                .await
                .map_err(|e| Fault::network("gopeed", e))?
        } else {
            json!({"cloud":[]})
        };
        return Ok(
            json!({"running":running,"transfers":transfers,"endpoint":endpoint,"quark":engine.quark_accounts()?,"last_result":engine.last_bridge_result()?}),
        );
    }
    if matches!(command, GopeedControl::Stop { .. }) {
        if running {
            client
                .post(format!("{endpoint}/v1/gopeed/stop"))
                .bearer_auth(&token)
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|e| Fault::network("gopeed", e))?;
        }
        return Ok(json!({"stop_requested":running}));
    }
    let folder = paired_folder(home, &endpoint, &token)?;
    let install = matches!(command, GopeedControl::Install { .. });
    let mut exe = std::env::current_exe().map_err(|e| Fault::io("gopeed", e))?;
    if install {
        exe = desktop::private_copy(home, &exe)?;
    }
    if !running {
        let mut cmd = Command::new(&exe);
        cmd.arg("--data")
            .arg(home)
            .arg("serve")
            .arg("--port")
            .arg(port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        workers::detached(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| Fault::io("gopeed", e))?;
        for _ in 0..50 {
            if ready().await? {
                break;
            }
            if child
                .try_wait()
                .map_err(|e| Fault::io("gopeed", e))?
                .is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !ready().await? {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Fault::new(
                "BRIDGE_START_FAILED",
                "gopeed",
                "Background bridge did not become ready",
            ));
        }
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    let at_login = match command {
        GopeedControl::Install {
            interactive: true, ..
        } => desktop::ask_startup(),
        GopeedControl::Install { at_login, .. } | GopeedControl::Setup { at_login, .. } => at_login,
        _ => unreachable!(),
    };
    let mut result = json!({"running":true,"endpoint":endpoint,"extension_folder":folder,"instructions":"在 Gopeed 扩展页从文件夹安装 extension_folder，然后直接粘贴分享链接。"});
    if at_login {
        match desktop::login_item(home, port, Some(&exe)) {
            Ok(path) => result["login_item"] = json!(path),
            // Failure to register optional startup shouldn't block the current session.
            Err(error) if install => result["startup_error"] = json!(error),
            Err(error) => return Err(error),
        }
    }
    if let GopeedControl::Install { no_open, .. } = command {
        result["companion"] = json!(exe);
        result["reused_running"] = json!(running);
        let requested = !no_open && desktop::open_extension(&folder);
        result["open_requested"] = json!(requested);
        result["open_failed"] = json!(!no_open && !requested);
    }
    Ok(result)
}
