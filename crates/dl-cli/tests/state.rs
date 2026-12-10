//! Multi-process regression: concurrent first use of a fresh state directory
//! used to race on SQLite's WAL switch ("database is locked"). POSIX locks are
//! per process, so this needs real processes, not threads.
use std::process::{Command, Stdio};

#[test]
fn concurrent_processes_initialize_fresh_state() {
    let binary = env!("CARGO_BIN_EXE_dl");
    let root = tempfile::tempdir().unwrap();
    let mut failures = vec![];
    for round in 0..25 {
        let home = root.path().join(format!("state-{round}"));
        let children: Vec<_> = (0..12)
            .map(|_| {
                Command::new(binary)
                    .args(["--json", "tasks", "--data"])
                    .arg(&home)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in children {
            let output = child.wait_with_output().unwrap();
            if !output.status.success() {
                failures.push(String::from_utf8_lossy(&output.stdout).into_owned());
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failed: {:?}",
        failures.len(),
        failures.first()
    );
}
