use dl_core::{Engine, model::Fault};
#[cfg(unix)]
use std::io;
use std::{
    process::{Command, Stdio},
    time::Duration,
};
pub async fn start_worker(engine: &Engine) -> Result<(), Fault> {
    if engine.worker_running()? {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| Fault::io("worker", e))?;
    let mut cmd = Command::new(exe);
    cmd.arg("--data")
        .arg(std::path::absolute(engine.data_dir()).map_err(|e| Fault::io("worker", e))?)
        .arg("worker")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detached(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| Fault::io("worker", e))?;
    for _ in 0..50 {
        if engine.worker_running()? {
            // Reap this child when the launcher is a long-lived TUI.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(());
        }
        if child
            .try_wait()
            .map_err(|e| Fault::io("worker", e))?
            .is_some()
        {
            // Another concurrent launcher may have won the worker lease.
            if engine.worker_running()? {
                return Ok(());
            }
            return Err(Fault::new(
                "WORKER_START_FAILED",
                "worker",
                "Worker exited before acquiring its lease",
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(Fault::new(
        "WORKER_START_FAILED",
        "worker",
        "Worker did not become ready within five seconds",
    ))
}

pub(crate) fn detached(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Only the async-signal-safe setsid syscall runs between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x00000008 | 0x00000200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    }
}
