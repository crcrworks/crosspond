//! Exercise the production Pi bash-timeout extension's `tool_call` hook.
#[tokio::test]
async fn bash_default_timeout_only_fills_omitted_timeouts() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        tokio::process::Command::new("node")
            .arg(root.join("tests/fixtures/pi-bash-timeout-test.mjs"))
            .arg(root.join("src/pi/bash_timeout.mjs"))
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("Pi bash-timeout extension test must finish")
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
