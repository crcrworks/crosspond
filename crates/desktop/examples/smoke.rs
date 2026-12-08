//! The whole lifecycle against a real smolvm: create, start, a display port, an
//! `exec` into the helper's mount, one screenshot, stop, delete — and then the
//! boot reaper finding nothing left.
//!
//! ```sh
//! SMOLVM=/path/to/smolvm IMAGE=alpine cargo run -p zeron-desktop --example smoke -- /tmp/scratch
//! ```
//!
//! Not a unit test: it needs a hypervisor, an image and about a minute. Run it
//! when changing the launch shape, the helper mount or the RFB reader.

use std::path::PathBuf;
use std::time::Instant;

use zeron_desktop::{DesktopSettings, Supervisor};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let data = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "/tmp/desktop-smoke".into()),
    );
    std::fs::create_dir_all(&data)?;
    let supervisor = Supervisor::open(&data, "smoke-engine");

    // The helper: built by scripts/desktop/build-helper.sh, or pointed at.
    let helper = std::env::var("HELPER")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("crates/desktop/helper/dist/zeron-atspi-helper"));
    let helper = supervisor.prepare_helper(&helper)?;
    println!("helper dir {}", helper.display());

    let mut settings = DesktopSettings {
        image: std::env::var("IMAGE").unwrap_or_else(|_| "alpine".into()),
        smolvm: std::env::var("SMOLVM").unwrap_or_else(|_| "smolvm".into()),
        cpus: 2,
        memory_mib: 2048,
        ..Default::default()
    };
    settings.vnc_base_port = std::env::var("VNC_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(5911);
    supervisor.set_settings(settings).await?;

    let started = Instant::now();
    let machine = match supervisor.ensure("smoke-task", true).await {
        Ok(machine) => machine,
        Err(err) => {
            eprintln!("start failed: {err}");
            std::process::exit(1);
        }
    };
    println!(
        "started {} in {:?}: {:?}",
        machine.machine,
        started.elapsed(),
        machine.summary()
    );

    // One frame from the host's framebuffer: the port is the machine's, and the
    // read proves the display was presented rather than merely listening.
    let shot = Instant::now();
    match supervisor.screenshot("smoke-task", None, Some(640)).await {
        Ok(frame) => println!(
            "screenshot {}×{} in {:?} ({} bytes rgba)",
            frame.width,
            frame.height,
            shot.elapsed(),
            frame.rgba.len()
        ),
        Err(err) => println!("screenshot: {err}"),
    }

    // An `exec` through the helper's mount, exactly as the tool does it.
    match supervisor
        .helper(
            "smoke-task",
            &serde_json::json!({ "action": "tree", "depth": 1, "max": 5 }),
        )
        .await
    {
        Ok(reply) => println!("helper: {}", serde_json::to_string(&reply)?),
        Err(err) => println!("helper: {err}"),
    }

    let stop = Instant::now();
    supervisor
        .stop("smoke-task", "the smoke run is over")
        .await?;
    println!("stopped in {:?}", stop.elapsed());
    let orphans = supervisor.reap_orphans().await?;
    println!("orphans reaped afterwards: {orphans}");
    Ok(())
}
