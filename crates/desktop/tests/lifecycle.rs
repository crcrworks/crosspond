//! The lifecycle, against a fake `smolvm` instead of a real micro VM: the
//! ordering, the caps and the reaper are what this issue's first acceptance
//! criterion is about, and none of them needs a hypervisor to check.
//!
//! The observations are a script's: every call the supervisor made is written
//! to a log the test reads back.

use std::path::{Path, PathBuf};
use std::time::Duration;

use zeron_desktop::supervisor::{State, Supervisor};

/// A `smolvm` that records what it was asked and answers the three commands
/// the supervisor uses. `machine ls --json` reports `crosspond-…` machines as
/// the test wrote them.
struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("smolvm");
        let log = dir.path().join("calls.log");
        let state = dir.path().join("machines.json");
        std::fs::write(&state, "[]").unwrap();
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
echo "$@" >> {log}
case "$1 $2" in
  "machine create") echo created ;;
  "machine start") echo started ;;
  "machine mount") echo mounted ;;
  "machine ls") cat {state} ;;
  "machine stop") echo stopped ;;
  "machine delete") echo deleted ;;
  "machine checkpoint")
    prev=""
    for arg in "$@"; do
      if [ "$prev" = "-o" ] || [ "$prev" = "--output" ]; then
        printf 'checkpoint:%s' "$arg" > "$arg"
      fi
      prev="$arg"
    done
    echo checkpointed ;;
  "machine exec")
    shift 3
    # the exec's command is after `--name <name> --`
    echo '{{"ok":true}}' ;;
  *) echo other ;;
esac
"#,
                log = log.display(),
                state = state.display(),
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn program(&self) -> PathBuf {
        self.dir.path().join("smolvm")
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("calls.log")).unwrap_or_default()
    }

    fn set_machines(&self, machines: &str) {
        std::fs::write(self.dir.path().join("machines.json"), machines).unwrap();
    }
}

/// A supervisor over `data` with `program` configured, or with nothing
/// configured at all (`None`), as a clean install starts out.
async fn supervisor_with(data: &Path, program: Option<PathBuf>) -> std::sync::Arc<Supervisor> {
    std::fs::create_dir_all(data.join("desktop/helper")).unwrap();
    std::fs::write(data.join("desktop/helper/zeron-atspi-helper"), b"helper").unwrap();
    let supervisor = Supervisor::open(data, "engine-1");
    supervisor.without_display_probe();
    let settings = zeron_desktop::DesktopSettings {
        smolvm: program
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        ..Default::default()
    };
    supervisor.set_settings(settings).await.unwrap();
    supervisor
}

async fn supervisor(fake: &Fake) -> std::sync::Arc<Supervisor> {
    let dir = tempfile::tempdir().unwrap();
    std::mem::forget(dir);
    let data = fake.dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let supervisor = Supervisor::open(&data, "engine-1");
    // The helper must exist: a machine without it is refused by name.
    std::fs::create_dir_all(data.join("desktop/helper")).unwrap();
    std::fs::write(data.join("desktop/helper/zeron-atspi-helper"), b"helper").unwrap();
    supervisor.without_display_probe();
    let settings = zeron_desktop::DesktopSettings {
        smolvm: fake.program().display().to_string(),
        max_running: 2,
        ..Default::default()
    };
    supervisor.set_settings(settings).await.unwrap();
    supervisor
}

#[tokio::test]
async fn an_installed_runtime_is_used_without_a_download_or_a_person_s_help() {
    // Issue #474: the runtime the engine fetched itself is found by itself.
    // The marker and the program are what a completed bootstrap leaves; a
    // start then runs them with no `smolvm` setting and no `PATH` entry.
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    let install = zeron_desktop::runtime::install_dir(&data);
    std::fs::create_dir_all(&install).unwrap();
    std::fs::copy(fake.program(), install.join("smolvm")).unwrap();
    zeron_desktop::runtime::mark_installed(&install).unwrap();
    let supervisor = supervisor_with(&data, None).await;
    let status = supervisor
        .runtime_status()
        .await
        .expect("a runtime is found");
    assert_eq!(status.state, "ready");
    assert_eq!(
        status.path.as_deref(),
        Some(install.join("smolvm").display().to_string().as_str())
    );
    supervisor.ensure("task-a", true).await.unwrap();
    let calls = std::fs::read_to_string(fake.dir.path().join("calls.log")).unwrap();
    assert!(
        calls.contains("machine create --name crosspond-task-a"),
        "{calls}"
    );
}

#[tokio::test]
async fn an_explicit_setting_wins_over_the_fetched_runtime() {
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    let install = zeron_desktop::runtime::install_dir(&data);
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join("smolvm"), b"#!/bin/sh\nexit 1\n").unwrap();
    zeron_desktop::runtime::mark_installed(&install).unwrap();
    let supervisor = supervisor_with(&data, Some(fake.program())).await;
    let status = supervisor.runtime_status().await.unwrap();
    assert_eq!(
        status.state, "override",
        "the person's answer, not the copy"
    );
    assert_eq!(
        status.path.as_deref(),
        Some(fake.program().display().to_string().as_str())
    );
    supervisor.ensure("task-a", true).await.unwrap();
    assert!(
        fake.calls()
            .contains("machine create --name crosspond-task-a"),
        "the configured program ran"
    );
}

#[tokio::test]
async fn a_status_that_said_nothing_is_asked_again_after_the_setting_changes() {
    // Issue #474's review: the answer to "which runtime?" is cached, and it
    // depends on the `smolvm` setting — so setting one must not leave a start
    // pointed at the runtime the person just replaced (or vice versa).
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    let supervisor = supervisor_with(&data, None).await;
    let before = supervisor.runtime_status().await;
    if before
        .as_ref()
        .is_some_and(|status| status.state == "override")
    {
        eprintln!("this host has a smolvm on PATH: skipping the ordering assertion");
        return;
    }
    let settings = zeron_desktop::DesktopSettings {
        smolvm: fake.program().display().to_string(),
        ..Default::default()
    };
    supervisor.set_settings(settings).await.unwrap();
    let after = supervisor.runtime_status().await.expect("the new answer");
    assert_eq!(after.state, "override", "the setting is what a start uses");
    assert_eq!(
        after.path.as_deref(),
        Some(fake.program().display().to_string().as_str())
    );
}

#[tokio::test]
async fn a_machine_is_visible_as_provisioning_while_it_is_being_made() {
    // Issue #474's review: on a clean install the runtime fetch happens inside
    // a start, and a pane reading `DesktopStatus` during that download must
    // see a machine being provisioned rather than nothing at all. The row is
    // inserted before the runtime is resolved, so this holds for the fetch
    // itself; a fake runtime slow enough to observe stands in for it.
    let fake = Fake::new();
    // `machine create` takes a moment, which is the window the row must cover.
    let script = fake.dir.path().join("smolvm");
    let body = std::fs::read_to_string(&script).unwrap();
    std::fs::write(
        &script,
        body.replace("echo created", "sleep 0.4; echo created"),
    )
    .unwrap();
    let data = fake.dir.path().join("data");
    let supervisor = supervisor_with(&data, Some(fake.program())).await;
    let starting = tokio::spawn({
        let supervisor = supervisor.clone();
        async move { supervisor.ensure("task-a", true).await }
    });
    let mut seen_provisioning = false;
    for _ in 0..100 {
        if let Some(row) = supervisor.get("task-a").await
            && row.state == State::Provisioning
        {
            seen_provisioning = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let started = starting.await.unwrap().unwrap();
    assert_eq!(started.state, State::Ready);
    assert!(
        seen_provisioning,
        "the row was never visible as provisioning while the machine was being made"
    );
}

#[tokio::test]
async fn a_failed_start_keeps_its_row_and_its_reason_for_the_pane() {
    // Issue #474's review: `get` is for callers that will send the machine
    // something, so it hides an `error` row; the pane needs the row *with* the
    // reason, which is what `row` is for.
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    // A runtime program that fails every command: the start gets as far as
    // smolvm, then records why.
    let broken = fake.dir.path().join("broken-smolvm");
    std::fs::write(
        &broken,
        b"#!/bin/sh\necho 'the runtime is missing its libkrunfw' >&2\nexit 3\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let supervisor = supervisor_with(&data, Some(broken)).await;
    let refused = supervisor.ensure("task-a", true).await.unwrap_err();
    assert!(refused.to_string().contains("libkrunfw"), "{refused}");
    assert!(
        supervisor.get("task-a").await.is_none(),
        "a failed machine is not one a ticket can be minted for"
    );
    let row = supervisor.row("task-a").await.expect("the row is kept");
    assert_eq!(row.state, State::Error);
    assert!(
        row.reason
            .as_deref()
            .is_some_and(|reason| reason.contains("libkrunfw")),
        "the reason travels with the row: {:?}",
        row.reason
    );
}

#[tokio::test]
async fn asking_what_a_machine_would_run_never_downloads_it() {
    // The bootstrap is a start's business, and `bootstrap_runtime` is where it
    // happens: a status call — what a pane asks every time it opens — answers
    // from the disk (or `PATH`) and stops there, rather than pulling 46 MB
    // behind the person's back.
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    let supervisor = supervisor_with(&data, None).await;
    // (A `smolvm` on this test machine's `PATH` is a legitimate answer — the
    // lookup's last resort — so what is asserted is the answer's shape and
    // that nothing was fetched.)
    match supervisor.runtime_status().await {
        Some(status) => {
            assert_eq!(status.state, "ready", "{status:?}");
            assert!(status.path.is_some(), "a ready runtime names its program");
        }
        None => assert_eq!(
            supervisor.runtime_status().await.map(|status| status.state),
            None,
            "a device with nothing installed keeps saying so"
        ),
    }
    assert!(
        !data.join("runtime").exists(),
        "a status call fetched the runtime: {}",
        data.join("runtime").display()
    );
}

#[tokio::test]
async fn two_owners_get_two_machines_and_a_second_call_reuses_the_first() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let a = supervisor.ensure("task-a", true).await.unwrap();
    let b = supervisor.ensure("task-b", true).await.unwrap();
    assert_eq!(a.state, State::Ready);
    assert_eq!(b.state, State::Ready);
    assert_ne!(a.machine, b.machine, "each task gets a machine of its own");
    assert_ne!(
        a.vnc_port, b.vnc_port,
        "two machines never share a display port"
    );
    let again = supervisor.ensure("task-a", true).await.unwrap();
    assert_eq!(
        again.machine, a.machine,
        "the same task reaches the same machine"
    );
    let calls = fake.calls();
    assert_eq!(calls.matches("machine start").count(), 2, "{calls}");
    assert_eq!(calls.matches("machine create").count(), 2, "{calls}");
    assert!(calls.contains("--label crosspond.owner=task-a"), "{calls}");
    assert!(
        calls.contains("--label crosspond.engine=engine-1"),
        "{calls}"
    );
}

#[tokio::test]
async fn a_stopped_machine_is_deleted_and_forgets_its_display_ticket() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    let (ticket, _) = supervisor.ticket("task-a").await.unwrap();
    assert!(supervisor.redeem(&ticket).await.is_some());
    supervisor.stop("task-a", "the work is done").await.unwrap();
    assert!(supervisor.get("task-a").await.is_none());
    assert!(
        supervisor.redeem(&ticket).await.is_none(),
        "a ticket dies with its machine"
    );
    let calls = fake.calls();
    assert!(
        calls.contains("machine stop --name crosspond-task-a"),
        "{calls}"
    );
    assert!(
        calls.contains("machine delete --force --name crosspond-task-a"),
        "{calls}"
    );
}

#[tokio::test]
async fn the_cap_stops_the_least_recently_used_machine() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    supervisor.ensure("task-b", true).await.unwrap();
    // Use task-a, so task-b is now the least recently used.
    supervisor.ensure("task-a", true).await.unwrap();
    supervisor.ensure("task-c", true).await.unwrap();
    let live: Vec<String> = supervisor
        .list()
        .await
        .into_iter()
        .map(|machine| machine.owner)
        .collect();
    assert_eq!(live.len(), 2, "the cap is two: {live:?}");
    assert!(
        !live.contains(&"task-b".to_owned()),
        "task-b was evicted: {live:?}"
    );
    let calls = fake.calls();
    assert!(
        calls.contains("machine stop --name crosspond-task-b"),
        "{calls}"
    );
}

#[tokio::test]
async fn an_idle_machine_is_reaped_and_a_closed_task_takes_its_machine_with_it() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-open", true).await.unwrap();
    supervisor.ensure("task-closed", true).await.unwrap();
    // Nothing is idle yet.
    let opened = |owner: &str, _task: bool| owner == "task-open";
    assert_eq!(
        supervisor.reap(opened).await.unwrap(),
        1,
        "the closed task's machine goes"
    );
    assert!(supervisor.get("task-open").await.is_some());

    // Half an hour later, the open one is idle.
    supervisor.advance_clock(Duration::from_secs(31 * 60));
    assert_eq!(supervisor.reap(opened).await.unwrap(), 1);
    assert!(supervisor.get("task-open").await.is_none());
}

#[tokio::test]
async fn a_kept_machine_survives_its_task_for_debugging() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let mut settings = supervisor.settings().await;
    settings.keep_after_task = true;
    supervisor.set_settings(settings).await.unwrap();
    supervisor.ensure("task-closed", true).await.unwrap();
    assert_eq!(supervisor.reap(|_, _| false).await.unwrap(), 0);
    assert!(supervisor.get("task-closed").await.is_some());
}

#[tokio::test]
async fn the_boot_reaper_stops_orphans_and_leaves_another_engines_machines_alone() {
    let fake = Fake::new();
    fake.set_machines(
        r#"[
          {"name": "crosspond-task-old", "labels": {"crosspond.desktop": "1", "crosspond.engine": "engine-1"}},
          {"name": "crosspond-task-other", "labels": {"crosspond.desktop": "1", "crosspond.engine": "engine-2"}},
          {"name": "someone-elses-vm", "labels": {}}
        ]"#,
    );
    let supervisor = supervisor(&fake).await;
    assert_eq!(supervisor.reap_orphans().await.unwrap(), 1);
    let calls = fake.calls();
    assert!(
        calls.contains("machine stop --name crosspond-task-old"),
        "{calls}"
    );
    assert!(
        !calls.contains("crosspond-task-other"),
        "another engine's is not ours: {calls}"
    );
    assert!(!calls.contains("someone-elses-vm"), "{calls}");
}

#[tokio::test]
async fn a_machine_without_the_helper_is_refused_by_name() {
    let fake = Fake::new();
    let data = fake.dir.path().join("bare");
    std::fs::create_dir_all(&data).unwrap();
    let supervisor = Supervisor::open(&data, "engine-1");
    let mut settings = supervisor.settings().await;
    settings.smolvm = fake.program().display().to_string();
    supervisor.set_settings(settings).await.unwrap();
    supervisor.without_display_probe();
    let err = supervisor
        .ensure("task-a", true)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("Reinstall Crosspond"), "{err}");
    assert!(err.contains("scripts/desktop/build-helper.sh"), "{err}");
    assert!(err.contains("source checkout"), "{err}");
    assert!(
        !fake.calls().contains("machine create") && !fake.calls().contains("machine start"),
        "nothing was booted: {}",
        fake.calls()
    );
}

#[tokio::test]
async fn a_helper_without_its_start_script_is_completed_before_the_boot() {
    let fake = Fake::new();
    // The state a stale install was found in (issue #512): the binary is
    // there, but the script the machine's workload runs is not. The guest
    // then dies with `/bin/sh: can't open start.sh`, and the only symptom was
    // a machine that stayed provisioning.
    let supervisor = supervisor(&fake).await;
    let helper = supervisor.helper_path();
    assert!(helper.exists());
    assert!(!helper.with_file_name("start.sh").exists());
    assert!(!helper.with_file_name("VERSION").exists());
    supervisor.ensure("task-a", true).await.unwrap();
    assert!(helper.with_file_name("start.sh").exists());
    assert_eq!(
        std::fs::read_to_string(helper.with_file_name("VERSION")).unwrap(),
        supervisor.helper_version()
    );
    let calls = fake.calls();
    assert!(calls.contains("machine start"), "{calls}");
}

#[tokio::test]
async fn a_wedged_machine_start_is_bounded_and_leaves_an_error_row() {
    let fake = Fake::new();
    let script = fake.dir.path().join("wedged");
    std::fs::write(
        &script,
        r#"#!/bin/sh
case "$1 $2" in
  "machine create") echo created ;;
  "machine start") sleep 30 ;;
  *) echo done ;;
esac
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let supervisor = supervisor(&fake).await;
    let mut settings = supervisor.settings().await;
    settings.smolvm = script.display().to_string();
    supervisor.set_settings(settings).await.unwrap();
    supervisor.set_launch_timeouts(
        Duration::from_secs(5),
        Duration::from_secs(1),
        Duration::from_secs(1),
    );
    let started = std::time::Instant::now();
    let err = supervisor
        .ensure("task-a", true)
        .await
        .unwrap_err()
        .to_string();
    assert!(started.elapsed() < Duration::from_secs(5), "{started:?}");
    assert!(
        err.contains("machine start did not finish within 1 s"),
        "{err}"
    );
    let rows = supervisor.list().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, State::Error);
    assert!(
        rows[0]
            .reason
            .as_deref()
            .is_some_and(|why| why.contains("within 1 s"))
    );
}

#[tokio::test]
async fn a_machine_that_never_presents_a_frame_fails_with_its_workload_log() {
    let fake = Fake::new();
    // A machine that starts but opens no display: its workload is said to have
    // printed something, and the error must carry it rather than only "still
    // provisioning".
    let script = fake.dir.path().join("silent");
    std::fs::write(
        &script,
        r#"#!/bin/sh
case "$1 $2" in
  "machine create") echo created ;;
  "machine start") echo started ;;
  "machine logs") echo "/bin/sh: can't open '/run/crosspond/start.sh'" ;;
  "machine status") echo "Machine 'x': running" ;;
  *) echo done ;;
esac
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A low, non-ephemeral port: another test's fake display asks the OS for
    // an ephemeral one, and must not land on the port this test expects to be
    // silent.
    let port = (5902..5940)
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .expect("a low free port");
    let supervisor = supervisor(&fake).await;
    supervisor.with_display_probe();
    let mut settings = supervisor.settings().await;
    settings.smolvm = script.display().to_string();
    settings.vnc_base_port = port;
    supervisor.set_settings(settings).await.unwrap();
    supervisor.set_launch_timeouts(
        Duration::from_secs(5),
        Duration::from_secs(5),
        Duration::from_secs(1),
    );
    let err = supervisor
        .ensure("task-a", true)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("no frame appeared"), "{err}");
    assert!(
        err.contains("can't open '/run/crosspond/start.sh'"),
        "{err}"
    );
}

#[tokio::test]
async fn a_failed_boot_is_reported_and_not_retried_as_ready() {
    let fake = Fake::new();
    // A smolvm that fails: the image is not there.
    let script = fake.dir.path().join("failing");
    std::fs::write(
        &script,
        "#!/bin/sh\necho 'pull access denied for nope' >&2\nexit 1\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let supervisor = supervisor(&fake).await;
    let mut settings = supervisor.settings().await;
    settings.smolvm = script.display().to_string();
    supervisor.set_settings(settings).await.unwrap();
    let err = supervisor
        .ensure("task-a", true)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("pull access denied for nope"), "{err}");
    let machine = supervisor.list().await;
    assert_eq!(machine.len(), 1);
    assert_eq!(machine[0].state, State::Error);
}

#[tokio::test]
async fn the_helper_is_installed_once_and_the_start_script_with_it() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let source = fake.dir.path().join("dist-helper");
    std::fs::write(&source, b"a different helper build").unwrap();
    let dir = supervisor.prepare_helper(&source).unwrap();
    assert_eq!(
        std::fs::read(dir.join("zeron-atspi-helper")).unwrap(),
        b"a different helper build"
    );
    assert!(dir.join("start.sh").exists());
    assert_eq!(
        std::fs::read_to_string(dir.join("VERSION")).unwrap(),
        supervisor.helper_version()
    );
    // The helper runs from the read-only mount, never from the image.
    let machine = supervisor.ensure("task-a", true).await.unwrap();
    let calls = fake.calls();
    assert!(
        calls.contains(&format!("{}:/run/crosspond:ro", dir.display())),
        "{calls}"
    );
    assert!(machine.machine.starts_with("crosspond-task-a"));
}

#[tokio::test]
async fn a_screenshot_reads_the_display_through_a_ticket() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    let (ticket, _) = supervisor.ticket("task-a").await.unwrap();
    // A ticket that is not one is refused before any socket is opened.
    let err = supervisor
        .screenshot_with_ticket("task-a", "not-a-ticket", None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("expired"), "{err}");
    assert!(
        supervisor
            .screenshot_with_ticket("task-a", &ticket, None, None)
            .await
            .is_err()
    );
    // (Nothing listens on the fake's port: the read fails, which is the
    // gate passing it through rather than the gate refusing it.)
    supervisor.advance_clock(zeron_desktop::TICKET_TTL + Duration::from_secs(1));
    let err = supervisor
        .screenshot_with_ticket("task-a", &ticket, None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("expired"), "{err}");
}

#[tokio::test]
async fn a_ticket_is_spent_once_and_an_expired_one_is_refused() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    let (ticket, _) = supervisor.ticket("task-a").await.unwrap();
    assert!(
        supervisor.redeem(&ticket).await.is_some(),
        "the first use opens it"
    );
    assert!(
        supervisor.redeem(&ticket).await.is_none(),
        "the same string is refused the second time"
    );
    // A second ticket, expired: refused, and refused again.
    let (short, _) = supervisor.ticket("task-a").await.unwrap();
    supervisor.advance_clock(zeron_desktop::TICKET_TTL + Duration::from_secs(1));
    assert!(supervisor.redeem(&short).await.is_none());
    assert!(supervisor.redeem(&short).await.is_none());
}

#[tokio::test]
async fn looking_at_a_ticket_does_not_spend_it_and_stopping_takes_the_takeover_with_it() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    let (ticket, port) = supervisor.ticket("task-a").await.unwrap();
    assert_eq!(supervisor.look(&ticket).await, Some(port));
    assert_eq!(supervisor.look(&ticket).await, Some(port), "still open");
    assert_eq!(supervisor.redeem(&ticket).await, Some(port));
    assert_eq!(supervisor.look(&ticket).await, None, "spent, so gone");

    // The person's takeover: on, seen, and off again.
    assert!(!supervisor.taken_over("task-a").await);
    assert!(supervisor.take_over("task-a", true).await);
    assert!(supervisor.taken_over("task-a").await);
    assert!(
        !supervisor.take_over("task-a", true).await,
        "already theirs"
    );
    assert!(supervisor.take_over("task-a", false).await);
    assert!(!supervisor.taken_over("task-a").await);
    // A machine that stops holds no takeover either.
    supervisor.take_over("task-a", true).await;
    supervisor.stop("task-a", "done").await.unwrap();
    assert!(!supervisor.taken_over("task-a").await);
}

#[tokio::test]
async fn an_agents_input_is_refused_while_the_person_has_the_machine() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    supervisor.take_over("task-a", true).await;
    let said = supervisor
        .input(
            "task-a",
            &serde_json::json!({ "action": "key", "key": "Return" }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(said.contains("the person is operating"), "{said}");
    // Let go: the refusal is not about the ticket, the display is next (and
    // nothing listens on the fake's port).
    supervisor.take_over("task-a", false).await;
    let said = supervisor
        .input(
            "task-a",
            &serde_json::json!({ "action": "key", "key": "Return" }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(!said.contains("the person is operating"), "{said}");
}

#[tokio::test]
async fn a_machine_mounts_the_dedicated_cache_and_points_the_toolchains_at_it() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    let cache = std::fs::canonicalize(fake.dir.path().join("data/desktop/cache")).unwrap();
    let calls = fake.calls();
    assert!(
        calls.contains(&format!("{}:/cache:rw", cache.display())),
        "the cache is not mounted: {calls}"
    );
    supervisor
        .run("task-a", "cargo build", Duration::from_secs(5))
        .await
        .unwrap();
    let calls = fake.calls();
    assert!(calls.contains("CARGO_HOME=/cache/cargo"), "{calls}");
    assert!(calls.contains("SCCACHE_DIR=/cache/sccache"), "{calls}");
    // Issue #572: guest cargo output is pinned machine-locally, never the
    // mounted worktree's target/ (and never the shared cache).
    assert!(
        calls.contains("CARGO_TARGET_DIR=/tmp/crosspond-cargo-target"),
        "{calls}"
    );
    assert!(calls.contains("CARGO_INCREMENTAL=0"), "{calls}");
    assert!(
        calls.contains("RUSTC_WRAPPER=/usr/local/bin/crosspond-rustc-wrapper"),
        "{calls}"
    );
}

#[tokio::test]
async fn a_cache_turned_off_is_neither_mounted_nor_exported() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let mut settings = supervisor.settings().await;
    settings.cache_max_bytes = 0;
    supervisor.set_settings(settings).await.unwrap();
    supervisor.ensure("task-a", true).await.unwrap();
    let calls = fake.calls();
    assert!(!calls.contains("/cache"), "{calls}");
    supervisor
        .run("task-a", "cargo build", Duration::from_secs(5))
        .await
        .unwrap();
    assert!(!fake.calls().contains("CARGO_HOME=/cache/cargo"));
    // The target pin is not cache-gated: with the cache off a guest build
    // must still not leak into the host worktree's target/.
    let calls = fake.calls();
    assert!(
        calls.contains("CARGO_TARGET_DIR=/tmp/crosspond-cargo-target"),
        "{calls}"
    );
    assert!(
        calls.contains("RUSTC_WRAPPER=/usr/local/bin/crosspond-rustc-wrapper"),
        "{calls}"
    );
    assert!(
        !calls.contains("SCCACHE_DIR=/cache/sccache"),
        "the shared sccache dir stays cache-gated: {calls}"
    );
}

#[tokio::test]
async fn a_cache_that_would_expose_the_home_or_data_dir_is_refused() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let mut settings = supervisor.settings().await;
    settings.cache_dir = "~".into();
    let err = supervisor
        .set_settings(settings)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("home folder"), "{err}");
}

#[tokio::test]
async fn a_folder_named_before_the_first_start_is_mounted_on_it() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let folder = tempfile::tempdir().unwrap();
    let shared = std::fs::canonicalize(folder.path()).unwrap();
    supervisor
        .share_worktree("task-a", &shared.display().to_string())
        .await
        .unwrap();
    let machine = supervisor.ensure("task-a", true).await.unwrap();
    assert_eq!(
        machine.worktree.as_deref(),
        Some(shared.display().to_string().as_str())
    );
    assert!(
        fake.calls()
            .contains(&format!("{}:/workspace", shared.display())),
        "the folder was not mounted: {}",
        fake.calls()
    );
}

#[tokio::test]
async fn a_folder_named_for_a_running_machine_is_mounted_live() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    let folder = tempfile::tempdir().unwrap();
    let shared = std::fs::canonicalize(folder.path()).unwrap();
    supervisor
        .share_worktree("task-a", &shared.display().to_string())
        .await
        .unwrap();
    let calls = fake.calls();
    assert!(
        calls.contains("machine mount add --name crosspond-task-a"),
        "{calls}"
    );
    assert!(
        calls.contains(&format!("{}:/workspace", shared.display())),
        "{calls}"
    );
    assert!(
        !calls.contains("machine stop"),
        "it restarted the machine: {calls}"
    );
}

#[tokio::test]
async fn a_configured_recipe_runs_its_install_cache_and_verify() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let mut settings = supervisor.settings().await;
    settings.recipes.insert(
        "python-dev".into(),
        zeron_desktop::EnvironmentRecipe {
            image: None,
            install: vec!["apk add --no-cache python3".into()],
            cache: vec![zeron_desktop::CacheDecl {
                env: "PIP_CACHE_DIR".into(),
                dir: "pip".into(),
            }],
            verify: vec!["python3 --version".into()],
        },
    );
    settings.recipe = "python-dev".into();
    supervisor.set_settings(settings).await.unwrap();
    // An unspecified start uses the configured default recipe.
    let machine = supervisor.ensure("task-a", true).await.unwrap();
    assert_eq!(machine.recipe.as_deref(), Some("python-dev"));
    assert!(machine.mounts.is_empty());
    // A per-start recipe overrides the configured default.
    let overridden = supervisor
        .ensure_with(
            "task-b",
            true,
            zeron_desktop::StartOptions {
                recipe: Some("base".into()),
                mounts: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(overridden.recipe.as_deref(), Some("base"));
    let calls = fake.calls();
    assert!(calls.contains("apk add --no-cache python3"), "{calls}");
    assert!(calls.contains("python3 --version"), "{calls}");
    assert!(calls.contains("PIP_CACHE_DIR=/cache/pip"), "{calls}");
    assert!(
        fake.dir.path().join("data/desktop/cache/pip").is_dir(),
        "the declared cache directory is created under /cache: {calls}"
    );
}

#[tokio::test]
async fn the_builtin_rust_dev_recipe_is_selected_per_start_and_cannot_be_swapped_while_running() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let machine = supervisor
        .ensure_with(
            "task-a",
            true,
            zeron_desktop::StartOptions {
                recipe: Some("rust-dev".into()),
                mounts: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(machine.recipe.as_deref(), Some("rust-dev"));
    let calls = fake.calls();
    assert!(
        calls.contains("--image ghcr.io/crcrworks/crosspond-desktop-dev:1-rust1.100.0-node22"),
        "{calls}"
    );
    for check in ["rustc --version", "cargo --version", "node --version"] {
        assert!(
            calls.contains(check),
            "missing recipe verification `{check}`: {calls}"
        );
    }
    let err = supervisor
        .ensure_with(
            "task-a",
            true,
            zeron_desktop::StartOptions {
                recipe: Some("base".into()),
                mounts: Vec::new(),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("already running recipe `rust-dev`"), "{err}");
    // An unspecified start reuses the running machine; only an explicit
    // different recipe is refused.
    let reused = supervisor.ensure("task-a", true).await.unwrap();
    assert_eq!(reused.machine, machine.machine);
    assert_eq!(reused.recipe.as_deref(), Some("rust-dev"));
    let err = supervisor
        .ensure_with(
            "task-b",
            true,
            zeron_desktop::StartOptions {
                recipe: Some("missing-recipe".into()),
                mounts: Vec::new(),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("not a desktop environment recipe"), "{err}");
    assert!(
        !fake.calls().contains("crosspond-task-b"),
        "an unknown recipe never boots"
    );
}

#[tokio::test]
async fn a_failed_recipe_verification_marks_the_start_failed_and_removes_the_machine() {
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(data.join("desktop/helper")).unwrap();
    std::fs::write(data.join("desktop/helper/zeron-atspi-helper"), b"helper").unwrap();
    let log = fake.dir.path().join("calls.log");
    let script = fake.dir.path().join("verify-fails");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
echo "$@" >> {log}
case "$1 $2" in
  "machine create") echo created ;;
  "machine start") echo started ;;
  "machine delete") echo deleted ;;
  "machine stop") echo stopped ;;
  "machine exec")
    case "$*" in
      *"go version"*) echo "go: not found" >&2; exit 1 ;;
    esac
    echo '{{"ok":true}}' ;;
  *) echo other ;;
esac
"#,
            log = log.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let supervisor = Supervisor::open(&data, "engine-1");
    supervisor.without_display_probe();
    let mut settings = zeron_desktop::DesktopSettings {
        smolvm: script.display().to_string(),
        ..Default::default()
    };
    settings.recipes.insert(
        "go-dev".into(),
        zeron_desktop::EnvironmentRecipe {
            install: vec!["apk add go".into()],
            verify: vec!["go version".into()],
            ..Default::default()
        },
    );
    supervisor.set_settings(settings).await.unwrap();
    let err = supervisor
        .ensure_with(
            "task-a",
            true,
            zeron_desktop::StartOptions {
                recipe: Some("go-dev".into()),
                mounts: Vec::new(),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("verification failed"), "{err}");
    assert!(supervisor.get("task-a").await.is_none());
    let row = supervisor
        .row("task-a")
        .await
        .expect("the error row is kept");
    assert_eq!(row.state, State::Error);
    assert!(
        row.reason
            .as_deref()
            .is_some_and(|reason| reason.contains("verification failed")),
        "{:?}",
        row.reason
    );
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(
        calls.contains("machine delete --force --name crosspond-builder-"),
        "a failed verification does not leave the clean builder behind: {calls}"
    );
    let snapshots = data.join("desktop/snapshots");
    let leftovers: Vec<_> = std::fs::read_dir(&snapshots)
        .map(|entries| entries.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "a failed preparation promoted a snapshot: {leftovers:?}"
    );
}

#[tokio::test]
async fn named_mounts_mount_ro_and_rw_and_scratch_stays_machine_local() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let reference = tempfile::tempdir().unwrap();
    let worktree = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let reference_path = std::fs::canonicalize(reference.path()).unwrap();
    let worktree_path = std::fs::canonicalize(worktree.path()).unwrap();
    let config_path = std::fs::canonicalize(config.path()).unwrap();
    let mut settings = supervisor.settings().await;
    settings.mounts = vec![zeron_desktop::NamedMount::ro(
        "reference",
        &reference_path.display().to_string(),
        "/reference",
    )];
    supervisor.set_settings(settings).await.unwrap();
    let machine = supervisor
        .ensure_with(
            "task-a",
            true,
            zeron_desktop::StartOptions {
                recipe: None,
                mounts: vec![
                    zeron_desktop::NamedMount::rw(
                        "worktree",
                        &worktree_path.display().to_string(),
                        "/workspace",
                    ),
                    zeron_desktop::NamedMount::scratch("scratch", "/scratch"),
                    zeron_desktop::NamedMount::ro(
                        "config",
                        &config_path.display().to_string(),
                        "/config",
                    ),
                ],
            },
        )
        .await
        .unwrap();
    assert_eq!(machine.recipe.as_deref(), Some("base"));
    assert_eq!(machine.mounts.len(), 4);
    assert_eq!(
        machine.worktree.as_deref(),
        Some(worktree_path.display().to_string().as_str())
    );
    let calls = fake.calls();
    assert!(
        calls.contains(&format!("{}:/reference:ro", reference_path.display())),
        "{calls}"
    );
    assert!(
        calls.contains(&format!("{}:/workspace:rw", worktree_path.display())),
        "{calls}"
    );
    assert!(
        calls.contains(&format!("{}:/config:ro", config_path.display())),
        "{calls}"
    );
    assert!(
        !calls.contains(":/scratch"),
        "a scratch mount is not a host volume: {calls}"
    );
    assert!(
        calls.contains("'/tmp/crosspond-scratch/scratch'"),
        "each named mount gets its isolated scratch: {calls}"
    );
    assert!(
        calls.contains("'/scratch'"),
        "a scratch mount is created inside the guest: {calls}"
    );
    let summary = machine.summary();
    assert!(
        summary["mounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|mount| mount["name"] == "scratch" && mount.get("host").is_none()),
        "{summary}"
    );
}

#[tokio::test]
async fn a_named_mount_can_be_added_to_a_running_machine_and_reserved_paths_are_refused() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = std::fs::canonicalize(folder.path()).unwrap();
    supervisor
        .share_mount(
            "task-a",
            &zeron_desktop::NamedMount::ro("reference", &path.display().to_string(), "/reference"),
        )
        .await
        .unwrap();
    let calls = fake.calls();
    assert!(
        calls.contains("machine mount add --name crosspond-task-a"),
        "{calls}"
    );
    assert!(
        calls.contains(&format!("{}:/reference:ro", path.display())),
        "{calls}"
    );
    supervisor
        .share_mount(
            "task-a",
            &zeron_desktop::NamedMount::scratch("scratch", "/scratch"),
        )
        .await
        .unwrap();
    assert!(
        fake.calls()
            .contains("mkdir -p '/scratch' '/tmp/crosspond-scratch/scratch'"),
        "{}",
        fake.calls()
    );
    let err = supervisor
        .share_mount(
            "task-a",
            &zeron_desktop::NamedMount::rw("reference", &path.display().to_string(), "/other"),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("already on the GUI machine"), "{err}");
    let err = supervisor
        .share_mount(
            "task-a",
            &zeron_desktop::NamedMount::ro(
                "same-path-other-name",
                &path.display().to_string(),
                "/reference",
            ),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("share the guest path"), "{err}");

    let mut settings = supervisor.settings().await;
    settings.mounts = vec![zeron_desktop::NamedMount::ro(
        "cache-alias",
        &path.display().to_string(),
        "/cache",
    )];
    let err = supervisor
        .set_settings(settings)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("reserved guest path"), "{err}");
}

#[tokio::test]
async fn a_start_with_duplicate_mount_specs_is_refused_before_booting() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let first = std::fs::canonicalize(first.path()).unwrap();
    let second = std::fs::canonicalize(second.path()).unwrap();
    let err = supervisor
        .ensure_with(
            "task-a",
            true,
            zeron_desktop::StartOptions {
                recipe: None,
                mounts: vec![
                    zeron_desktop::NamedMount::ro("ref", &first.display().to_string(), "/ref1"),
                    zeron_desktop::NamedMount::ro("ref", &second.display().to_string(), "/ref2"),
                ],
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("two mounts are named `ref`"), "{err}");
    let err = supervisor
        .ensure_with(
            "task-a",
            true,
            zeron_desktop::StartOptions {
                recipe: None,
                mounts: vec![
                    zeron_desktop::NamedMount::ro("a", &first.display().to_string(), "/same"),
                    zeron_desktop::NamedMount::ro("b", &second.display().to_string(), "/same"),
                ],
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("share the guest path"), "{err}");
    assert!(
        !fake.calls().contains("machine create"),
        "a rejected mount list never boots: {}",
        fake.calls()
    );
}

#[tokio::test]
async fn a_ticket_expires() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    supervisor.ensure("task-a", true).await.unwrap();
    let (ticket, port) = supervisor.ticket("task-a").await.unwrap();
    assert_eq!(supervisor.look(&ticket).await, Some(port));
    supervisor.advance_clock(zeron_desktop::TICKET_TTL + Duration::from_secs(1));
    assert_eq!(
        supervisor.redeem(&ticket).await,
        None,
        "an expired ticket opens nothing"
    );
}

#[tokio::test]
async fn a_clean_builder_promotes_a_snapshot_and_restore_re_resolves_mounts() {
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    let supervisor = supervisor_with(&data, Some(fake.program())).await;
    let archive = fake.dir.path().join("base.tar");
    std::fs::write(&archive, b"base image v1").unwrap();
    let reference_a = tempfile::tempdir().unwrap();
    let reference_a = std::fs::canonicalize(reference_a.path()).unwrap();
    let reference_b = tempfile::tempdir().unwrap();
    let reference_b = std::fs::canonicalize(reference_b.path()).unwrap();
    let cache_a = tempfile::tempdir().unwrap();
    let cache_a = std::fs::canonicalize(cache_a.path()).unwrap();
    let cache_b = tempfile::tempdir().unwrap();
    let cache_b = std::fs::canonicalize(cache_b.path()).unwrap();
    let mut settings = supervisor.settings().await;
    settings.image = archive.display().to_string();
    settings.recipe = "python-dev".into();
    settings.cache_dir = cache_a.display().to_string();
    settings.max_running = 10;
    settings.recipes.insert(
        "python-dev".into(),
        zeron_desktop::EnvironmentRecipe {
            install: vec!["apk add --no-cache python3".into()],
            cache: vec![zeron_desktop::CacheDecl {
                env: "PIP_CACHE_DIR".into(),
                dir: "pip".into(),
            }],
            verify: vec!["python3 --version".into()],
            ..Default::default()
        },
    );
    settings.mounts = vec![zeron_desktop::NamedMount::ro(
        "reference",
        &reference_a.display().to_string(),
        "/reference",
    )];
    supervisor.set_settings(settings.clone()).await.unwrap();

    let first = supervisor.ensure("task-a", true).await.unwrap();
    let key = first.snapshot.clone().expect("a snapshot key is recorded");
    assert!(!first.snapshot_hit, "the first use built the snapshot");
    assert!(
        first.mounts.iter().any(|m| m.name == "reference"),
        "the named mount is still recorded on the machine"
    );
    let store = zeron_desktop::snapshot::SnapshotStore::new(&data);
    let checkpoint = store.checkpoint_path(&key);
    let metadata_path = store.metadata_path(&key);
    assert!(checkpoint.is_file(), "the promoted checkpoint is there");
    assert!(metadata_path.is_file(), "its metadata is there");
    let metadata = std::fs::read_to_string(&metadata_path).unwrap();
    assert!(
        metadata.contains("\"helper\"") && metadata.contains("\"cache\""),
        "only logical mount names are recorded: {metadata}"
    );
    assert!(
        !metadata.contains(&reference_a.display().to_string())
            && !metadata.contains(&reference_b.display().to_string())
            && !metadata.contains(&cache_a.display().to_string()),
        "no host path belongs in snapshot metadata: {metadata}"
    );
    let calls = fake.calls();
    let builder_create = calls
        .lines()
        .find(|line| line.starts_with("machine create --name crosspond-builder-"))
        .unwrap_or_default();
    assert!(
        builder_create.contains(&format!("--image {}", archive.display())),
        "the builder boots the recipe's image: {builder_create}"
    );
    assert!(
        !builder_create.contains(":/reference:"),
        "the clean builder has no task source mounts: {builder_create}"
    );
    let target_create = calls
        .lines()
        .find(|line| line.starts_with("machine create --name crosspond-task-a"))
        .unwrap_or_default();
    assert!(
        target_create.contains("--from")
            && target_create.contains(&checkpoint.display().to_string()),
        "the target machine restores from the promoted checkpoint: {target_create}"
    );
    assert!(
        target_create.contains(&format!("{}:/cache:rw", cache_a.display())),
        "the captured cache mount is re-resolved to the current host path: {target_create}"
    );
    assert!(
        target_create.contains(&format!("{}:/run/crosspond:ro", data.join("desktop/helper").display())),
        "the captured helper mount is re-resolved: {target_create}"
    );
    assert!(
        !target_create.contains(":/reference:"),
        "a named mount that was not in the clean builder is attached live: {target_create}"
    );
    assert!(
        !target_create.contains("-- /bin/sh"),
        "a live checkpoint carries its workload command: {target_create}"
    );
    assert!(
        calls.contains(&format!(
            "machine mount add --name crosspond-task-a --volume {}:/reference:ro",
            reference_a.display()
        )),
        "the named mount is attached to the restored machine live: {calls}"
    );
    assert_eq!(
        calls.matches("apk add --no-cache python3").count(),
        1,
        "the recipe ran on the builder only: {calls}"
    );
    assert_eq!(
        calls.matches("python3 --version").count(),
        1,
        "verification ran on the builder only: {calls}"
    );
    assert_eq!(
        calls.matches("machine checkpoint").count(),
        1,
        "one checkpoint was produced: {calls}"
    );

    // Change the cache directory and the named mount's host path, but keep
    // the recipe and image: a second owner restores the same snapshot and
    // gets the new host paths — never the builder's.
    settings.cache_dir = cache_b.display().to_string();
    settings.mounts = vec![zeron_desktop::NamedMount::ro(
        "reference",
        &reference_b.display().to_string(),
        "/reference",
    )];
    supervisor.set_settings(settings).await.unwrap();
    let second = supervisor.ensure("task-b", true).await.unwrap();
    assert_eq!(second.snapshot.as_deref(), Some(key.as_str()));
    assert!(second.snapshot_hit, "the second use reused the snapshot");
    let calls = fake.calls();
    assert_eq!(
        calls.matches("machine checkpoint").count(),
        1,
        "no second builder ran: {calls}"
    );
    let second_create = calls
        .lines()
        .filter(|line| line.starts_with("machine create --name crosspond-task-b"))
        .next_back()
        .unwrap_or_default();
    assert!(
        second_create.contains(&format!("{}:/cache:rw", cache_b.display())),
        "restore relocated /cache to the current setting: {second_create}"
    );
    assert!(
        !second_create.contains(&format!("{}:/cache:rw", cache_a.display())),
        "the old cache host path is not reused: {second_create}"
    );
    assert!(
        calls.contains(&format!(
            "machine mount add --name crosspond-task-b --volume {}:/reference:ro",
            reference_b.display()
        )),
        "the named mount is attached from the new host path: {calls}"
    );
    assert!(
        !calls.contains(&format!("{}/reference:ro", reference_a.display())),
        "the restored machine never sees the builder's other host path: {calls}"
    );
}

#[tokio::test]
async fn a_failed_snapshot_promotion_is_discarded_and_the_start_falls_back() {
    let fake = Fake::new();
    let script = fake.program();
    let body = std::fs::read_to_string(&script).unwrap();
    std::fs::write(
        &script,
        body.replace(
            "    echo checkpointed ;;",
            "    echo 'checkpoint refused' >&2; exit 2 ;;",
        ),
    )
    .unwrap();
    let data = fake.dir.path().join("data");
    let supervisor = supervisor_with(&data, Some(script)).await;
    let archive = fake.dir.path().join("base.tar");
    std::fs::write(&archive, b"base image v1").unwrap();
    let mut settings = supervisor.settings().await;
    settings.image = archive.display().to_string();
    settings.recipe = "python-dev".into();
    settings.recipes.insert(
        "python-dev".into(),
        zeron_desktop::EnvironmentRecipe {
            install: vec!["apk add python3".into()],
            verify: vec!["python3 --version".into()],
            ..Default::default()
        },
    );
    supervisor.set_settings(settings).await.unwrap();
    let machine = supervisor.ensure("task-a", true).await.unwrap();
    assert_eq!(machine.state, State::Ready);
    assert!(
        machine.snapshot.is_none() && !machine.snapshot_hit,
        "a failed snapshot is not recorded as used: {machine:?}"
    );
    let snapshots = data.join("desktop/snapshots");
    let leftovers: Vec<_> = std::fs::read_dir(&snapshots)
        .map(|entries| entries.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "nothing was promoted or left temporary: {leftovers:?}"
    );
    let calls = fake.calls();
    assert!(
        calls.contains("machine checkpoint --name crosspond-builder-"),
        "the snapshot was attempted on the clean builder: {calls}"
    );
    assert!(
        calls.contains("machine delete --force --name crosspond-builder-"),
        "the builder was removed after the failed checkpoint: {calls}"
    );
    let target_create = calls
        .lines()
        .find(|line| line.starts_with("machine create --name crosspond-task-a"))
        .unwrap_or_default();
    assert!(
        target_create.contains(&format!("--image {}", archive.display())),
        "the fallback booted directly from the image: {target_create}"
    );
    assert_eq!(
        calls.matches("apk add python3").count(),
        2,
        "the fallback prepared the direct machine itself: {calls}"
    );
}

#[tokio::test]
async fn snapshots_keep_only_the_generation_cap_and_drop_the_oldest() {
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    let supervisor = supervisor_with(&data, Some(fake.program())).await;
    let archive = fake.dir.path().join("base.tar");
    std::fs::write(&archive, b"base image v1").unwrap();
    let mut settings = supervisor.settings().await;
    settings.image = archive.display().to_string();
    settings.recipe = "python-dev".into();
    settings.max_running = 10;
    assert_eq!(settings.snapshot_generations, 2, "2 generations is the default");
    supervisor.set_settings(settings.clone()).await.unwrap();
    let mut keys = Vec::new();
    for (owner, command) in [
        ("task-a", "apk add python3"),
        ("task-b", "apk add python3 go"),
        ("task-c", "apk add python3 go nodejs"),
    ] {
        settings.recipes.insert(
            "python-dev".into(),
            zeron_desktop::EnvironmentRecipe {
                install: vec![command.to_owned()],
                ..Default::default()
            },
        );
        supervisor.set_settings(settings.clone()).await.unwrap();
        let machine = supervisor.ensure(owner, true).await.unwrap();
        keys.push(machine.snapshot.clone().unwrap());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_ne!(keys[0], keys[1]);
    assert_ne!(keys[1], keys[2]);
    let store = zeron_desktop::snapshot::SnapshotStore::new(&data);
    assert!(!store.metadata_path(&keys[0]).exists());
    assert!(!store.checkpoint_path(&keys[0]).exists());
    assert!(store.metadata_path(&keys[1]).is_file());
    assert!(store.metadata_path(&keys[2]).is_file());
    let checkpoint_files = std::fs::read_dir(store.dir())
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".smolcheckpoint"))
        .count();
    assert_eq!(checkpoint_files, 2, "the cap keeps two generations");
}

#[tokio::test]
async fn restore_attaches_cache_live_when_the_builder_did_not_capture_one() {
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    let supervisor = supervisor_with(&data, Some(fake.program())).await;
    let archive = fake.dir.path().join("base.tar");
    std::fs::write(&archive, b"base image v1").unwrap();
    let mut settings = supervisor.settings().await;
    settings.image = archive.display().to_string();
    settings.recipe = "python-dev".into();
    settings.max_running = 10;
    settings.cache_max_bytes = 0;
    settings.recipes.insert(
        "python-dev".into(),
        zeron_desktop::EnvironmentRecipe {
            install: vec!["apk add python3".into()],
            ..Default::default()
        },
    );
    supervisor.set_settings(settings.clone()).await.unwrap();
    let first = supervisor.ensure("task-a", true).await.unwrap();
    let key = first.snapshot.clone().unwrap();
    let store = zeron_desktop::snapshot::SnapshotStore::new(&data);
    let metadata: zeron_desktop::SnapshotMetadata =
        serde_json::from_slice(&std::fs::read(store.metadata_path(&key)).unwrap()).unwrap();
    assert!(
        metadata.mounts.iter().all(|mount| mount.name != "cache"),
        "no cache mount was captured with the cache off: {:?}",
        metadata.mounts
    );
    // Turn the cache on: the same snapshot restores and the cache is attached
    // live after start (the checkpoint cannot add a new create-time mount).
    settings.cache_max_bytes = 20 * 1024 * 1024 * 1024;
    supervisor.set_settings(settings).await.unwrap();
    let second = supervisor.ensure("task-b", true).await.unwrap();
    assert!(second.snapshot_hit);
    let calls = fake.calls();
    let second_create = calls
        .lines()
        .find(|line| line.starts_with("machine create --name crosspond-task-b"))
        .unwrap_or_default();
    assert!(
        !second_create.contains(":/cache:"),
        "an uncaptured mount must not be passed to a live-checkpoint restore: {second_create}"
    );
    let cache = std::fs::canonicalize(data.join("desktop/cache")).unwrap();
    assert!(
        calls.contains(&format!(
            "machine mount add --name crosspond-task-b --volume {}:/cache:rw",
            cache.display()
        )),
        "the cache is attached live from its logical name: {calls}"
    );
}

#[tokio::test]
async fn a_captured_cache_is_relocated_even_when_the_cache_is_now_off() {
    let fake = Fake::new();
    let data = fake.dir.path().join("data");
    let supervisor = supervisor_with(&data, Some(fake.program())).await;
    let archive = fake.dir.path().join("base.tar");
    std::fs::write(&archive, b"base image v1").unwrap();
    let mut settings = supervisor.settings().await;
    settings.image = archive.display().to_string();
    settings.recipe = "python-dev".into();
    settings.max_running = 10;
    settings.recipes.insert(
        "python-dev".into(),
        zeron_desktop::EnvironmentRecipe {
            install: vec!["apk add python3".into()],
            ..Default::default()
        },
    );
    supervisor.set_settings(settings.clone()).await.unwrap();
    let first = supervisor.ensure("task-a", true).await.unwrap();
    assert!(!first.snapshot_hit);
    let cache = std::fs::canonicalize(data.join("desktop/cache")).unwrap();
    settings.cache_max_bytes = 0;
    supervisor.set_settings(settings).await.unwrap();
    let second = supervisor.ensure("task-b", true).await.unwrap();
    assert!(second.snapshot_hit);
    let calls = fake.calls();
    let second_create = calls
        .lines()
        .find(|line| line.starts_with("machine create --name crosspond-task-b"))
        .unwrap_or_default();
    assert!(
        second_create.contains(&format!("{}:/cache:rw", cache.display())),
        "the captured cache mount is still named for the restore: {second_create}"
    );
}

#[allow(dead_code)]
fn exists(path: &Path) -> bool {
    path.exists()
}

/// A display server that speaks just enough RFB for the host's client: the
/// handshake, one framebuffer whose size the test picks, one frame, then
/// silence (a guest that draws nothing more). It keeps every pointer message
/// the client sent and whether the client's socket is still open — the two
/// things the input and the stream-lifetime tests read.
struct FakeDisplay {
    port: u16,
    messages: std::sync::Arc<std::sync::Mutex<Vec<[u8; 6]>>>,
    open: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl FakeDisplay {
    /// A display on `port` (the machine's own, so the supervisor's port
    /// picker — which skips a port someone holds — lands there).
    fn new(port: u16, width: u16, height: u16) -> Self {
        use std::io::{Read as _, Write as _};
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        let messages: std::sync::Arc<std::sync::Mutex<Vec<[u8; 6]>>> = Default::default();
        let open = std::sync::Arc::new(AtomicBool::new(false));
        let (kept, live) = (messages.clone(), open.clone());
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            live.store(true, Ordering::Relaxed);
            let _ = stream.write_all(b"RFB 003.008\n");
            let mut version = [0u8; 12];
            if stream.read_exact(&mut version).is_err() {
                return;
            }
            let _ = stream.write_all(&[1, 1]);
            let mut chosen = [0u8; 1];
            if stream.read_exact(&mut chosen).is_err() {
                return;
            }
            let _ = stream.write_all(&[0, 0, 0, 0]);
            let mut shared = [0u8; 1];
            if stream.read_exact(&mut shared).is_err() {
                return;
            }
            let mut init = Vec::new();
            init.extend_from_slice(&width.to_be_bytes());
            init.extend_from_slice(&height.to_be_bytes());
            init.extend_from_slice(&[0u8; 16]);
            init.extend_from_slice(&0u32.to_be_bytes());
            let _ = stream.write_all(&init);
            let mut format = [0u8; 20];
            if stream.read_exact(&mut format).is_err() {
                return;
            }
            let mut header = [0u8; 4];
            if stream.read_exact(&mut header).is_err() {
                return;
            }
            let mut encodings =
                vec![0u8; usize::from(u16::from_be_bytes([header[2], header[3]])) * 4];
            if stream.read_exact(&mut encodings).is_err() {
                return;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
            let mut answered = false;
            let mut head = [0u8; 1];
            loop {
                match stream.read(&mut head) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(err)
                        if matches!(
                            err.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
                match head[0] {
                    // FramebufferUpdateRequest: one frame the first time (so
                    // a viewer is connected), then nothing at all — a guest
                    // that went quiet.
                    3 => {
                        let mut rest = [0u8; 9];
                        if stream.read_exact(&mut rest).is_err() {
                            break;
                        }
                        if !answered {
                            answered = true;
                            let mut update = Vec::new();
                            update.push(0);
                            update.push(0);
                            update.extend_from_slice(&1u16.to_be_bytes());
                            update.extend_from_slice(&0u16.to_be_bytes());
                            update.extend_from_slice(&0u16.to_be_bytes());
                            update.extend_from_slice(&1u16.to_be_bytes());
                            update.extend_from_slice(&1u16.to_be_bytes());
                            update.extend_from_slice(&0i32.to_be_bytes());
                            update.extend_from_slice(&[7u8, 8, 9, 255]);
                            let _ = stream.write_all(&update);
                        }
                    }
                    // PointerEvent: kept whole (`[5, buttons, x, y]`).
                    5 => {
                        let mut rest = [0u8; 5];
                        if stream.read_exact(&mut rest).is_err() {
                            break;
                        }
                        kept.lock()
                            .unwrap()
                            .push([head[0], rest[0], rest[1], rest[2], rest[3], rest[4]]);
                    }
                    // KeyEvent (8 bytes): read and dropped.
                    4 => {
                        let mut rest = [0u8; 7];
                        if stream.read_exact(&mut rest).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            live.store(false, Ordering::Relaxed);
        });
        Self {
            port,
            messages,
            open,
        }
    }

    fn messages(&self) -> Vec<[u8; 6]> {
        self.messages.lock().unwrap().clone()
    }

    fn open(&self) -> bool {
        self.open.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// A supervisor with one running machine on `port`, and a display server
/// listening there once the machine exists (so the supervisor's port picker —
/// which skips a port someone holds — picks the one the test will serve).
async fn supervisor_and_display(
    width: u16,
    height: u16,
) -> (std::sync::Arc<Supervisor>, FakeDisplay) {
    // A free port, reserved for the machine: the listener that found it is
    // dropped so the picker sees it free, then the display takes it back.
    let port = {
        let held = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        held.local_addr().unwrap().port()
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    std::mem::forget(dir);
    let supervisor = Supervisor::open(&root, "engine-1");
    std::fs::create_dir_all(root.join("desktop/helper")).unwrap();
    std::fs::write(root.join("desktop/helper/zeron-atspi-helper"), b"helper").unwrap();
    // A fake `smolvm` that boots nothing: the machine row is what the display
    // tests reach.
    let script = root.join("smolvm");
    std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    supervisor
        .set_settings(zeron_desktop::DesktopSettings {
            smolvm: script.display().to_string(),
            vnc_base_port: port,
            max_running: 1,
            ..Default::default()
        })
        .await
        .unwrap();
    supervisor.without_display_probe();
    let machine = supervisor.ensure("task-a", true).await.unwrap();
    assert_eq!(machine.vnc_port, port);
    let display = FakeDisplay::new(port, width, height);
    (supervisor, display)
}

#[tokio::test]
async fn a_wheel_step_reaches_the_guest_as_button_four_and_five_presses() {
    let (supervisor, display) = supervisor_and_display(64, 48).await;
    // Exactly what the viewer's pane sends for a wheel over a point: the step
    // and where the pointer is (the pane maps its box's point first).
    supervisor
        .person_input(
            "task-a",
            &serde_json::json!({ "action": "wheel", "wheel": 1, "x": 10, "y": 20 }),
        )
        .await
        .unwrap();
    // The move (no button), then button 5 down and up. (The display's own
    // thread reads them asynchronously: waited for, not assumed.)
    let mut messages = display.messages();
    for _ in 0..50 {
        if messages.len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        messages = display.messages();
    }
    assert_eq!(messages.len(), 3, "{messages:?}");
    assert_eq!(messages[0], [5, 0, 0, 10, 0, 20]);
    assert_eq!(messages[1], [5, 5, 0, 10, 0, 20], "button 5 pressed");
    assert_eq!(messages[2], [5, 0, 0, 10, 0, 20], "and released");
}

#[tokio::test]
async fn a_closed_viewer_closes_its_display_connection_even_when_the_guest_is_quiet() {
    let (supervisor, display) = supervisor_and_display(64, 48).await;
    let (ticket, _) = supervisor.ticket("task-a").await.unwrap();
    let mut session = supervisor.live("task-a", &ticket).await.unwrap();
    // The first frame arrives, so the connection is up…
    let frame = tokio::time::timeout(Duration::from_secs(5), session.recv())
        .await
        .expect("a first frame")
        .expect("a frame");
    assert_eq!((frame.w, frame.h), (1, 1));
    assert!(display.open(), "the display connection is up");
    // …and the viewer going away closes it, with no further frame needed.
    drop(session);
    let mut closed = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if !display.open() {
            closed = true;
            break;
        }
    }
    assert!(closed, "the display connection outlived the viewer");
}

#[tokio::test]
async fn a_bot_persistent_vm_stops_without_deleting_and_restarts_same_disk() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let opts = || zeron_desktop::MachineOptions {
        isolation: zeron_desktop::Isolation::Bot,
        profile: zeron_desktop::Profile::Headless,
        bot_id: Some("ada".into()),
        ..Default::default()
    };
    let machine = supervisor
        .ensure_machine("bot:ada", false, opts())
        .await
        .unwrap();
    assert_eq!(machine.machine, "crosspond-bot-ada");
    assert_eq!(machine.profile, zeron_desktop::Profile::Headless);
    assert_eq!(machine.isolation, zeron_desktop::Isolation::Bot);
    assert_eq!(
        machine.vnc_port, 0,
        "a headless VM allocates no display port"
    );
    let summary = machine.summary();
    assert_eq!(summary["persistent"], true);
    assert_eq!(summary["profile"], "headless");
    assert!(summary["viewer"].is_null(), "{summary}");
    let calls = fake.calls();
    let create = calls
        .lines()
        .find(|line| line.starts_with("machine create --name crosspond-bot-ada"))
        .unwrap_or_default()
        .to_owned();
    assert!(!create.contains("--gpu"), "headless omits --gpu: {create}");
    assert!(create.contains("--net-backend virtio-net"), "{create}");
    assert!(
        create.contains("--label crosspond.persistent=1"),
        "{create}"
    );
    assert!(create.contains("--label crosspond.bot=ada"), "{create}");
    assert!(create.contains("--label crosspond.vm=bot"), "{create}");
    assert!(
        create.ends_with("/bin/sh /run/crosspond/headless.sh"),
        "{create}"
    );
    assert!(
        calls.contains("machine exec --name crosspond-bot-ada -- /bin/true"),
        "headless readiness is an exec probe: {calls}"
    );

    supervisor
        .stop("bot:ada", "the visit is done")
        .await
        .unwrap();
    assert!(supervisor.get("bot:ada").await.is_none());
    let row = supervisor.row("bot:ada").await.expect("stopped row kept");
    assert_eq!(row.state, State::Stopped);
    let calls = fake.calls();
    assert!(
        calls.contains("machine stop --name crosspond-bot-ada"),
        "{calls}"
    );
    assert!(
        !calls.contains("machine delete --force --name crosspond-bot-ada"),
        "stopping a persistent VM must keep its disk: {calls}"
    );

    let again = supervisor
        .ensure_machine("bot:ada", false, opts())
        .await
        .unwrap();
    assert_eq!(again.state, State::Ready);
    let calls = fake.calls();
    assert_eq!(
        calls
            .matches("machine create --name crosspond-bot-ada")
            .count(),
        1,
        "restarting reuses the named machine, never recreates it: {calls}"
    );
    assert!(
        calls.contains(
            "machine update --name crosspond-bot-ada -- /bin/sh /run/crosspond/headless.sh"
        ),
        "{calls}"
    );
    assert_eq!(
        calls
            .matches("machine start --name crosspond-bot-ada")
            .count(),
        2,
        "{calls}"
    );

    // Switch the same stopped machine to the desktop profile: update workload
    // only, same disk, no create.
    supervisor.stop("bot:ada", "switch").await.unwrap();
    let desktop = supervisor
        .ensure_machine(
            "bot:ada",
            false,
            zeron_desktop::MachineOptions {
                isolation: zeron_desktop::Isolation::Bot,
                profile: zeron_desktop::Profile::Desktop,
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(desktop.profile, zeron_desktop::Profile::Desktop);
    assert_ne!(desktop.vnc_port, 0, "desktop allocates a display port");
    let calls = fake.calls();
    assert!(
        calls
            .contains("machine update --name crosspond-bot-ada -- /bin/sh /run/crosspond/start.sh"),
        "{calls}"
    );
    assert_eq!(
        calls
            .matches("machine create --name crosspond-bot-ada")
            .count(),
        1,
        "{calls}"
    );
    let err = supervisor
        .ensure_machine("bot:ada", false, opts())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("already running with profile `desktop`"),
        "{err}"
    );

    // Reset is the explicit destructive action.
    supervisor.reset("bot:ada").await.unwrap();
    assert!(supervisor.row("bot:ada").await.is_none());
    let calls = fake.calls();
    assert!(
        calls.contains("machine delete --force --name crosspond-bot-ada"),
        "{calls}"
    );
}

#[tokio::test]
async fn a_persistent_bot_vm_needs_no_display_helper_and_refuses_display_actions() {
    let fake = Fake::new();
    let data = fake.dir.path().join("no-helper-data");
    std::fs::create_dir_all(&data).unwrap();
    let supervisor = Supervisor::open(&data, "engine-1");
    supervisor.without_display_probe();
    let mut settings = supervisor.settings().await;
    settings.smolvm = fake.program().display().to_string();
    supervisor.set_settings(settings).await.unwrap();
    let machine = supervisor
        .ensure_machine(
            "bot:ada",
            false,
            zeron_desktop::MachineOptions {
                isolation: zeron_desktop::Isolation::Bot,
                profile: zeron_desktop::Profile::Headless,
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(machine.state, State::Ready);
    assert!(data.join("desktop/helper/headless.sh").is_file());
    let said = supervisor.ticket("bot:ada").await.unwrap_err().to_string();
    assert!(said.contains("headless"), "{said}");
    let said = supervisor
        .helper("bot:ada", &serde_json::json!({ "action": "tree" }))
        .await
        .unwrap_err()
        .to_string();
    assert!(said.contains("headless"), "{said}");
    // Headless exec is structured and does not export display variables.
    let output = supervisor
        .exec("bot:ada", "echo hi", Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(output.exit_code, 0);
    let calls = fake.calls();
    assert!(!calls.contains("WAYLAND_DISPLAY="), "{calls}");
    assert!(!calls.contains("DISPLAY=:0"), "{calls}");
    assert!(
        calls.contains("CROSSPOND_SCRATCH_DIR=/tmp/crosspond-scratch"),
        "{calls}"
    );
}

#[tokio::test]
async fn a_persistent_bot_vm_is_reaped_by_stop_only_and_not_by_task_close() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let opts = || zeron_desktop::MachineOptions {
        isolation: zeron_desktop::Isolation::Bot,
        profile: zeron_desktop::Profile::Headless,
        bot_id: Some("ada".into()),
        ..Default::default()
    };
    supervisor
        .ensure_machine("bot:ada", false, opts())
        .await
        .unwrap();
    // Closing a task must not touch the bot's persistent VM.
    assert_eq!(supervisor.reap(|_, _| false).await.unwrap(), 0);
    assert!(supervisor.get("bot:ada").await.is_some());
    // Idle stops it, keeping its disk and its stopped row.
    supervisor.advance_clock(Duration::from_secs(31 * 60));
    assert_eq!(supervisor.reap(|_, _| false).await.unwrap(), 1);
    assert!(supervisor.get("bot:ada").await.is_none());
    assert_eq!(
        supervisor.row("bot:ada").await.unwrap().state,
        State::Stopped
    );
    let calls = fake.calls();
    assert!(
        calls.contains("machine stop --name crosspond-bot-ada"),
        "{calls}"
    );
    assert!(
        !calls.contains("machine delete --force --name crosspond-bot-ada"),
        "{calls}"
    );
}

#[tokio::test]
async fn the_boot_reaper_stops_persistent_orphans_but_never_deletes_them() {
    let fake = Fake::new();
    fake.set_machines(
        r#"[
          {"name": "crosspond-bot-ada", "labels": {"crosspond.vm": "bot", "crosspond.persistent": "1", "crosspond.bot": "ada", "crosspond.engine": "engine-1"}},
          {"name": "crosspond-task-old", "labels": {"crosspond.desktop": "1", "crosspond.engine": "engine-1"}}
        ]"#,
    );
    let supervisor = supervisor(&fake).await;
    assert_eq!(supervisor.reap_orphans().await.unwrap(), 2);
    let calls = fake.calls();
    assert!(
        calls.contains("machine stop --name crosspond-bot-ada"),
        "{calls}"
    );
    assert!(
        !calls.contains("machine delete --force --name crosspond-bot-ada"),
        "a persistent VM is never deleted by the reaper: {calls}"
    );
    assert!(
        calls.contains("machine delete --force --name crosspond-task-old"),
        "an isolated orphan is still deleted: {calls}"
    );
}

#[tokio::test]
async fn isolated_mode_still_gets_the_disposable_machine_and_its_own_disk() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake).await;
    let machine = supervisor
        .ensure_machine(
            "task-cut",
            true,
            zeron_desktop::MachineOptions {
                isolation: zeron_desktop::Isolation::Isolated,
                profile: zeron_desktop::Profile::Desktop,
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(machine.machine, "crosspond-task-cut");
    assert_eq!(machine.isolation, zeron_desktop::Isolation::Isolated);
    let calls = fake.calls();
    assert!(calls.contains("--name crosspond-task-cut"), "{calls}");
    assert!(!calls.contains("crosspond-bot-ada"), "{calls}");
    supervisor.stop("task-cut", "done").await.unwrap();
    let calls = fake.calls();
    assert!(
        calls.contains("machine delete --force --name crosspond-task-cut"),
        "{calls}"
    );
}

#[tokio::test]
async fn a_persistent_bot_vm_is_rediscovered_after_an_engine_restart() {
    let fake = Fake::new();
    fake.set_machines(
        r#"[
          {"name": "crosspond-bot-ada", "labels": {
            "crosspond.vm": "bot",
            "crosspond.persistent": "1",
            "crosspond.bot": "ada",
            "crosspond.recipe": "bot-headless",
            "crosspond.engine": "engine-1"
          }}
        ]"#,
    );
    let supervisor = supervisor(&fake).await;
    let machine = supervisor
        .ensure_machine(
            "bot:ada",
            false,
            zeron_desktop::MachineOptions {
                isolation: zeron_desktop::Isolation::Bot,
                profile: zeron_desktop::Profile::Headless,
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(machine.machine, "crosspond-bot-ada");
    assert_eq!(machine.recipe.as_deref(), Some("bot-headless"));
    let calls = fake.calls();
    assert!(
        !calls.contains("machine delete --force --name crosspond-bot-ada"),
        "rediscovery never deletes the existing disk: {calls}"
    );
    assert!(
        !calls
            .lines()
            .any(|line| line.starts_with("machine create --name crosspond-bot-ada")),
        "rediscovery reuses the existing machine: {calls}"
    );
    assert!(
        calls.contains(
            "machine update --name crosspond-bot-ada -- /bin/sh /run/crosspond/headless.sh"
        ),
        "{calls}"
    );
    assert!(
        calls.contains("machine start --name crosspond-bot-ada"),
        "{calls}"
    );
}
