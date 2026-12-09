//! Bounded, cancellable executable adapter. No shell, config inheritance or model.
use crate::model::Fault;
use std::{
    ffi::{OsStr, OsString},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};
use tokio_util::sync::CancellationToken;

pub(crate) struct Output {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub success: bool,
}
async fn bounded(mut pipe: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>, Fault> {
    let mut result = Vec::new();
    let mut buf = [0; 8192];
    loop {
        let n = pipe
            .read(&mut buf)
            .await
            .map_err(|e| Fault::io("subprocess", e))?;
        if n == 0 {
            break;
        }
        if result.len() + n > limit {
            return Err(Fault::new(
                "PROCESS_OUTPUT_LIMIT",
                "subprocess",
                "Executable output exceeded its limit",
            ));
        }
        result.extend_from_slice(&buf[..n]);
    }
    Ok(result)
}
pub(crate) async fn run(
    executable: &OsStr,
    args: &[OsString],
    input: &[u8],
    cancel: &CancellationToken,
    timeout: Duration,
) -> Result<Output, Fault> {
    if cancel.is_cancelled() {
        return Err(Fault::cancelled());
    }
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|e| {
        Fault::new(
            if e.kind() == std::io::ErrorKind::NotFound {
                "DEPENDENCY_MISSING"
            } else {
                "PROCESS_START_FAILED"
            },
            "subprocess",
            "Optional executable unavailable; run dl doctor",
        )
        .cause(e.kind())
    })?;
    let pid = child.id();
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let result = tokio::select! {biased;
     _=cancel.cancelled()=>Err(Fault::cancelled()),
     _=tokio::time::sleep(timeout)=>Err(Fault::new("PROCESS_TIMEOUT","subprocess","Optional executable exceeded time limit")),
     result=async{
      let write=async{stdin.write_all(input).await.map_err(|e|Fault::io("subprocess",e))?;drop(stdin);Ok::<_,Fault>(())};
      let wait=async{child.wait().await.map_err(|e|Fault::io("subprocess",e))};
      let(stdout,stderr,_,status)=tokio::try_join!(bounded(stdout,8<<20),bounded(stderr,256<<10),write,wait)?;
      Ok(Output{stdout,stderr,success:status.success()})
     }=>result,
    };
    if result.is_err() {
        #[cfg(unix)]
        if let Some(pid) = pid {
            // Child was created in a fresh process group.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        if let Some(pid) = pid {
            let mut killer = Command::new("taskkill");
            killer
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let _ = tokio::time::timeout(Duration::from_secs(10), killer.status()).await;
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    result
}
/// Executable diagnostics are untrusted. Strip URLs, user-provided secrets and
/// control characters before exposing them to a caller or terminal.
pub(crate) fn diagnostic(bytes: &[u8], secrets: &[&str]) -> String {
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    for secret in secrets {
        if !secret.is_empty() {
            text = text.replace(secret, "[redacted]");
        }
    }
    text.split_whitespace()
        .map(|word| {
            if word.contains("://") {
                "[url]".to_owned()
            } else {
                word.chars().filter(|c| !c.is_control()).collect()
            }
        })
        .collect::<Vec<String>>()
        .join(" ")
        .chars()
        .take(1200)
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn redacts() {
        let s = diagnostic(
            b"ERROR https://secret/x?token=q Bearer123\x1b\n",
            &["Bearer123"],
        );
        assert!(!s.contains("secret"));
        assert!(!s.contains("Bearer123"));
        assert!(!s.contains('\x1b'));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_kills_process() {
        let token = CancellationToken::new();
        let stop = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            stop.cancel();
        });
        let e = run(
            OsStr::new("/bin/sleep"),
            &["5".into()],
            b"",
            &token,
            Duration::from_secs(10),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(e.code, "CANCELLED");
    }
}
