//! Clean-environment snapshot lifecycle against a real smolvm (issue #572,
//! second stage): build on a clean builder, then restore for a second owner
//! with different host mount paths and verify nothing from the old mounts (or
//! the builder's cache) entered the machine or the checkpoint.
//!
//! ```sh
//! SMOLVM=/path/to/smolvm IMAGE=/path/to/desktop.tar \
//! HELPER=crates/desktop/helper/dist/zeron-atspi-helper \
//! cargo run -p zeron-desktop --example snapshot -- /tmp/cp572-real
//! ```
//!
//! Not a unit test: it needs a hypervisor, a desktop image and a helper.

use std::path::{Path, PathBuf};
use std::time::Instant;

use zeron_desktop::{DesktopSettings, EnvironmentRecipe, NamedMount, Supervisor};

fn marker(dir: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("marker.txt"), text).unwrap();
    dir.to_owned()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let root = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "/tmp/cp572-real".into()),
    );
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(&data)?;
    let host_a = marker(&root.join("hostA"), "HOST_A_SECRET");
    let host_b = marker(&root.join("hostB"), "HOST_B_ONLY");
    let ref_a = marker(&root.join("refA"), "REF_A_SECRET");
    let ref_b = marker(&root.join("refB"), "REF_B_ONLY");
    let cache_a = marker(&root.join("cacheA"), "CACHE_A_SECRET");
    let cache_b = marker(&root.join("cacheB"), "CACHE_B_ONLY");

    let supervisor = Supervisor::open(&data, "snapshot-example");
    let helper = std::env::var("HELPER")
        .unwrap_or_else(|_| "crates/desktop/helper/dist/zeron-atspi-helper".into());
    supervisor.prepare_helper(Path::new(&helper))?;
    let mut settings = DesktopSettings {
        image: std::env::var("IMAGE").unwrap_or_else(|_| "alpine".into()),
        smolvm: std::env::var("SMOLVM").unwrap_or_else(|_| "smolvm".into()),
        recipe: "marker".into(),
        cache_dir: cache_a.display().to_string(),
        vnc_base_port: std::env::var("VNC_PORT")
            .ok()
            .and_then(|port| port.parse().ok())
            .unwrap_or(5960),
        max_running: 4,
        ..Default::default()
    };
    settings.recipes.insert(
        "marker".into(),
        EnvironmentRecipe {
            install: vec![
                "mkdir -p /opt/prepared && echo PREPARED > /opt/prepared/marker".into(),
            ],
            verify: vec!["grep -q PREPARED /opt/prepared/marker".into()],
            ..Default::default()
        },
    );
    settings.mounts = vec![
        NamedMount::rw("worktree", &host_a.display().to_string(), "/workspace"),
        NamedMount::ro("reference", &ref_a.display().to_string(), "/reference"),
    ];
    supervisor.set_settings(settings.clone()).await?;

    let started = Instant::now();
    let first = supervisor.ensure("task-a", true).await?;
    let key = first
        .snapshot
        .clone()
        .ok_or_else(|| anyhow::anyhow!("the first start did not build a snapshot: {first:?}"))?;
    println!(
        "first built in {:?}: key={key} hit={} machine={}",
        started.elapsed(),
        first.snapshot_hit,
        first.machine
    );
    let checkpoint = zeron_desktop::snapshot::SnapshotStore::new(&data).checkpoint_path(&key);
    println!(
        "checkpoint {} bytes {}",
        checkpoint.display(),
        std::fs::metadata(&checkpoint)?.len()
    );
    supervisor
        .run(
            "task-a",
            "echo FROM_A > /workspace/from-guest-A.txt; echo MADE > /opt/prepared/guest-made",
            std::time::Duration::from_secs(30),
        )
        .await?;
    supervisor.stop("task-a", "snapshot example phase A done").await?;

    settings.cache_dir = cache_b.display().to_string();
    settings.mounts = vec![
        NamedMount::rw("worktree", &host_b.display().to_string(), "/workspace"),
        NamedMount::ro("reference", &ref_b.display().to_string(), "/reference"),
    ];
    supervisor.set_settings(settings).await?;
    let started = Instant::now();
    let second = supervisor.ensure("task-b", true).await?;
    println!(
        "second restored in {:?}: key={:?} hit={} machine={}",
        started.elapsed(),
        second.snapshot,
        second.snapshot_hit,
        second.machine
    );
    anyhow::ensure!(second.snapshot.as_deref() == Some(key.as_str()), "key changed");
    anyhow::ensure!(second.snapshot_hit, "second start did not reuse the snapshot");
    for (name, expected, command) in [
        ("prepared", "PREPARED", "cat /opt/prepared/marker"),
        ("workspace", "HOST_B_ONLY", "cat /workspace/marker.txt"),
        ("reference", "REF_B_ONLY", "cat /reference/marker.txt"),
        ("cache", "CACHE_B_ONLY", "cat /cache/marker.txt"),
        (
            "old-mount-content",
            "ABSENT",
            "test ! -e /workspace/from-guest-A.txt && echo ABSENT",
        ),
    ] {
        let out = supervisor
            .run("task-b", command, std::time::Duration::from_secs(30))
            .await?;
        anyhow::ensure!(
            out.trim() == expected,
            "{name}: expected {expected:?}, got {:?}",
            out.trim()
        );
        println!("{name}: {}", out.trim());
    }
    supervisor
        .run(
            "task-b",
            "echo B_WROTE > /workspace/from-guest-B.txt",
            std::time::Duration::from_secs(30),
        )
        .await?;
    anyhow::ensure!(host_b.join("from-guest-B.txt").exists(), "new workspace write missing");
    anyhow::ensure!(
        !host_a.join("from-guest-B.txt").exists(),
        "the new machine wrote the old host directory"
    );
    supervisor.stop("task-b", "snapshot example phase B done").await?;
    println!("orphans reaped afterwards: {}", supervisor.reap_orphans().await?);
    println!(
        "metadata: {}",
        std::fs::read_to_string(zeron_desktop::snapshot::SnapshotStore::new(&data).metadata_path(&key))?
    );
    Ok(())
}
