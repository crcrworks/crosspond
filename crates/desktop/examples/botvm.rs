//! Headless persistent bot VM against a real smolvm (issue #1098): create
//! from `bot-headless`, exec, write a persisted file and a start hook, stop
//! (disk kept), restart (same disk + hook ran), then reset (disk gone).
//!
//! ```sh
//! SMOLVM=/path/to/smolvm cargo run -p zeron-desktop --example botvm -- /tmp/botvm-smoke
//! ```
//!
//! Run when changing the persistent lifecycle, the headless start script or
//! the bot recipe. It needs a hypervisor, network (Alpine pull/packages) and
//! about a minute.

use std::path::PathBuf;
use std::time::Duration;

use zeron_desktop::{Isolation, MachineOptions, Profile, Supervisor};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let data = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "/tmp/botvm-smoke".into()),
    );
    std::fs::create_dir_all(&data)?;
    let supervisor = Supervisor::open(&data, "botvm-smoke");
    let mut settings = supervisor.settings().await;
    settings.smolvm = std::env::var("SMOLVM").unwrap_or_else(|_| "smolvm".into());
    settings.cpus = 2;
    settings.memory_mib = 2048;
    supervisor.set_settings(settings).await?;

    let options = || MachineOptions {
        isolation: Isolation::Bot,
        profile: Profile::Headless,
        bot_id: Some("smoke".into()),
        ..Default::default()
    };
    let started = supervisor
        .ensure_machine("bot:smoke", false, options())
        .await?;
    println!(
        "started {} (recipe {:?}, profile {}, isolation {})",
        started.machine,
        started.recipe,
        started.profile.as_str(),
        started.isolation.as_str()
    );
    assert_eq!(started.machine, "crosspond-bot-smoke");
    assert_eq!(started.profile, Profile::Headless);
    assert_eq!(started.vnc_port, 0);

    let first = supervisor
        .exec(
            "bot:smoke",
            r#"set -e
ls -l /dev/net/tun
wg --version
command -v wireguard-go
mkdir -p /etc/crosspond/start.d
printf '#!/bin/sh\necho booted >> /root/boot.log\n' > /etc/crosspond/start.d/boot.sh
chmod +x /etc/crosspond/start.d/boot.sh
echo persisted-vpn-config > /root/persisted.conf
echo first-exec-ok"#,
            Duration::from_secs(60),
        )
        .await?;
    print!("{}", first.stdout);
    if first.exit_code != 0 {
        anyhow::bail!("first exec failed: {}", first.stderr);
    }
    assert!(first.stdout.contains("first-exec-ok"), "{}", first.stdout);
    // Secrets/persistent state live on the VM disk, never in the shared public
    // /cache (which every machine can see and GC can delete).
    let cache_check = supervisor
        .exec(
            "bot:smoke",
            "test ! -e /cache/persisted.conf && test ! -e /cache/boot.log && echo cache-clean",
            Duration::from_secs(30),
        )
        .await?;
    assert!(
        cache_check.exit_code == 0 && cache_check.stdout.contains("cache-clean"),
        "persistent state leaked into /cache: {:?}",
        cache_check
    );

    // Headless refuses display actions by name.
    let refused = supervisor
        .ticket("bot:smoke")
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("headless"), "{refused}");

    supervisor.stop("bot:smoke", "done").await?;
    assert!(supervisor.get("bot:smoke").await.is_none());
    assert_eq!(
        supervisor.row("bot:smoke").await.unwrap().state,
        zeron_desktop::State::Stopped
    );

    let again = supervisor
        .ensure_machine("bot:smoke", false, options())
        .await?;
    assert_eq!(again.machine, "crosspond-bot-smoke");
    let second = supervisor
        .exec(
            "bot:smoke",
            "cat /root/persisted.conf; echo boots=$(wc -l < /root/boot.log); cat /etc/crosspond/start.d/boot.sh >/dev/null && echo hook-kept; ls -l /dev/net/tun",
            Duration::from_secs(60),
        )
        .await?;
    print!("{}", second.stdout);
    assert!(
        second.stdout.contains("persisted-vpn-config"),
        "{}",
        second.stdout
    );
    assert!(second.stdout.contains("hook-kept"), "{}", second.stdout);
    assert!(
        second.stdout.lines().any(|line| {
            line.trim()
                .strip_prefix("boots=")
                .and_then(|n| n.parse::<u32>().ok())
                .is_some_and(|n| n >= 1)
        }),
        "the start hook did not run on boot: {}",
        second.stdout
    );

    supervisor.reset("bot:smoke").await?;
    assert!(supervisor.row("bot:smoke").await.is_none());
    println!("BOTVM_SMOKE_OK");
    Ok(())
}
