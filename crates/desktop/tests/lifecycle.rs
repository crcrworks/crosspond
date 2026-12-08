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
    assert!(err.contains("scripts/desktop/build-helper.sh"), "{err}");
    assert!(
        !fake.calls().contains("machine create") && !fake.calls().contains("machine start"),
        "nothing was booted: {}",
        fake.calls()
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

#[allow(dead_code)]
fn exists(path: &Path) -> bool {
    path.exists()
}
