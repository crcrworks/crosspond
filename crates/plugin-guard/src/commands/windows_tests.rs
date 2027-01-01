use super::*;

fn allowed(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

/// Repro: a program found on PATH is the `.exe` when both an extensionless
/// file and a `.exe` of the same name are in a directory (PATHEXT order),
/// not the extensionless file that Windows cannot launch directly.
#[test]
fn repro_find_prefers_the_exe_over_an_extensionless_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("tool"), b"not an executable").unwrap();
    std::fs::write(dir.path().join("tool.exe"), b"MZ").unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let found = find("tool", &path).expect("tool found");
    assert_eq!(
        found.file_name().and_then(|n| n.to_str()),
        Some("tool.exe"),
        "find picked {found:?}"
    );
}

/// Repro: a `.cmd` shim on PATH is run through `cmd.exe`, not spawned as a
/// native image (which fails with ERROR_BAD_EXE_FORMAT, os error 193).
#[test]
fn repro_a_cmd_shim_runs_through_cmd_exe() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("shim.cmd"), b"@echo off\r\necho from-shim\r\n").unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let ran = run_on(
        &json!({ "program": "shim", "args": [] }),
        &allowed(&["shim"]),
        &path,
        &|_| false,
    )
    .expect("the shim started");
    assert_eq!(ran["status"].as_i64(), Some(0), "{ran}");
    assert_eq!(ran["stdout"].as_str().map(str::trim), Some("from-shim"), "{ran}");
}

/// Repro: a timeout must end the whole process tree. A batch that starts a
/// grandchild inheriting the pipes must not keep `run()` waiting after the
/// timeout has passed.
#[test]
fn repro_timeout_ends_a_grandchild_holding_the_pipes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("spawn.cmd"),
        b"@echo off\r\nstart /b cmd /c \"ping -n 3 127.0.0.1 >nul\"\r\nping -n 10 127.0.0.1 >nul\r\n",
    )
    .unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let start = Instant::now();
    let ran = run_on(
        &json!({ "program": "spawn", "timeout": 0.3 }),
        &allowed(&["spawn"]),
        &path,
        &|_| false,
    )
    .unwrap();
    let took = start.elapsed();
    assert_eq!(ran["status"].as_i64(), Some(-1), "{ran}");
    assert!(took < Duration::from_secs(1), "run() waited {took:?} for a grandchild holding the pipes");
}

/// A `.bat` shim is also a batch script, and its arguments survive quoting.
#[test]
fn repro_a_bat_shim_runs_through_cmd_exe_with_arguments() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("shim.bat"),
        b"@echo off\r\necho first=%~1\r\n",
    )
    .unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let ran = run_on(
        &json!({ "program": "shim", "args": ["a b"] }),
        &allowed(&["shim"]),
        &path,
        &|_| false,
    )
    .expect("the .bat shim started");
    assert_eq!(ran["status"].as_i64(), Some(0), "{ran}");
    assert_eq!(ran["stdout"].as_str().map(str::trim), Some("first=a b"), "{ran}");
}
