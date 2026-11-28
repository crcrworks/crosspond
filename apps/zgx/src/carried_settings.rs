//! The sidebar as you had it in the app this one replaces: the first time a
//! beta opens, what `ui-settings.json` says of the sidebar becomes its own
//! `ui.persist` values. Only what it has no value for yet, so what you've
//! changed here stays, and a value once carried is its own from then on.
//!
//! Pinned chats and sections aren't here: the engine keeps them, for either app.
//!
//! The rebrand moved the app id (`zeron` → `crosspond`), and with it the folder
//! `ui.persist` lives in. [`carry_persisted`] copies that folder over once, so
//! an install upgraded across the rebrand keeps its accent, text size, motion,
//! code font and the rest.

use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};

/// The app ids this one had before the rebrand (the shipping app's, and the
/// development build's), whose `ui.persist` folder is carried over once.
#[cfg(feature = "beta")]
const RETIRED_APP_IDS: &[&str] = &["zeron"];
#[cfg(not(feature = "beta"))]
const RETIRED_APP_IDS: &[&str] = &["zeron-zgx", "zeron"];

const SIDEBAR: &str = "screens%2Fshell%2Fsidebar.luau%3A%3Ashell_sidebar_";
const VIEW: &str = "screens%2Fshell%2Fview.luau%3A%3Ashell_";

/// `settings` (`ui-settings.json`) as files of `ui.persist`, each a name and
/// its value; only what it says and this app has.
fn carried(settings: &Json) -> Vec<(String, Json)> {
    let mut out = Vec::new();
    let sidebar = |name: &str| format!("{SIDEBAR}{name}.json");
    for (from, to) in [
        ("sidebarCompact", "compact"),
        ("sidebarShowProjectIcon", "show_project_icon"),
        ("sidebarShowHarness", "show_harness"),
        ("sidebarShowBranch", "show_branch"),
        ("sidebarShowPullRequest", "show_pr"),
        ("sidebarShowProjectFilter", "show_project_filter"),
        ("sidebarShowArchived", "show_archived"),
    ] {
        if let Some(on) = settings[from].as_bool() {
            out.push((sidebar(to), json!(on)));
        }
    }
    if let Some(width) = settings["sidebarWidth"].as_f64() {
        out.push((sidebar("width"), json!(width)));
    }
    match settings["sidebarSort"].as_str() {
        Some("lastUpdated") => out.push((sidebar("sort"), json!("updated"))),
        Some("created") => out.push((sidebar("sort"), json!("created"))),
        _ => {}
    }
    match settings["sidebarOrganization"].as_str() {
        Some("byProject") => out.push((sidebar("organize"), json!(["project"]))),
        Some("byDevice") => out.push((sidebar("organize"), json!(["device"]))),
        Some("inOneList") => out.push((sidebar("organize"), json!([]))),
        _ => {}
    }
    if let Some(shut) = settings["sidebarCollapsed"].as_bool() {
        out.push((format!("{VIEW}collapsed.json"), json!(shut)));
    }
    out
}

/// Writes into `state` (the app window's `ui.persist` folder) what `settings`
/// says and `state` has no value for. A setting that can't be written is left
/// at its default.
fn carry_into(state: &Path, settings: &Json) {
    let wanted = carried(settings);
    if wanted.is_empty() || std::fs::create_dir_all(state).is_err() {
        return;
    }
    for (name, value) in wanted {
        let file = state.join(name);
        if !file.exists() {
            let _ = std::fs::write(file, value.to_string());
        }
    }
}

/// Before the main window's scripts first read them.
pub fn carry(ui_settings: Option<&Path>, state: Option<&Path>) {
    let (Some(from), Some(state)) = (ui_settings, state) else {
        return;
    };
    let Some(settings) = std::fs::read(from)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Json>(&bytes).ok())
    else {
        return;
    };
    carry_into(state, &settings);
}

/// Copies the `ui.persist` folders of the app ids this one had before the
/// rebrand into `state` (this app's own), once (`retired` resolves an app id
/// to where that app kept its values).
///
/// Each value is copied only where `state` has nothing for it, and the marker
/// beside `state` records that it happened, so a later launch (with its own
/// choices since) never has them replaced. Called before the first window's
/// scripts read their persisted values.
pub fn carry_persisted(retired: impl Fn(&str) -> Option<PathBuf>, state: Option<&Path>) {
    let Some(state) = state else { return };
    let Some(folder) = state.parent() else { return };
    let marker = folder.join("carried-from");
    if marker.exists() {
        return;
    }
    for app_id in RETIRED_APP_IDS {
        let Some(from) = retired(app_id) else {
            continue;
        };
        let Some(from) = from.parent() else {
            continue;
        };
        if from == folder {
            continue;
        }
        copy_missing(from, folder);
    }
    // The marker beside `state`: from here on this app's own values win, even
    // if the old folder changes again.
    let _ = std::fs::create_dir_all(folder);
    let _ = std::fs::write(&marker, RETIRED_APP_IDS.join(","));
}

/// Every file under `from` into `to` where `to` has none of that name.
fn copy_missing(from: &Path, to: &Path) {
    let Ok(entries) = std::fs::read_dir(from) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name() else {
            continue;
        };
        let dest = to.join(name);
        if path.is_dir() {
            if dest.is_dir() || !dest.exists() {
                copy_missing(&path, &dest);
            }
        } else if path.is_file() && !dest.exists() {
            let _ = std::fs::create_dir_all(to);
            let _ = std::fs::copy(&path, &dest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(state: &Path, name: &str) -> Json {
        serde_json::from_slice(&std::fs::read(state.join(format!("{SIDEBAR}{name}.json"))).unwrap())
            .unwrap()
    }

    #[test]
    fn the_sidebar_comes_across_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let settings = json!({
            "sidebarOrganization": "byDevice", "sidebarSort": "created", "sidebarCompact": false,
            "sidebarShowHarness": false, "sidebarShowPullRequest": false, "sidebarWidth": 293.5,
            "sidebarCollapsed": true,
        });
        carry_into(dir.path(), &settings);
        assert_eq!(read(dir.path(), "organize"), json!(["device"]));
        assert_eq!(read(dir.path(), "sort"), json!("created"));
        assert_eq!(read(dir.path(), "compact"), json!(false));
        assert_eq!(read(dir.path(), "show_harness"), json!(false));
        assert_eq!(read(dir.path(), "show_pr"), json!(false));
        assert_eq!(read(dir.path(), "width"), json!(293.5));
        assert!(dir.path().join(format!("{VIEW}collapsed.json")).exists());
        // What it doesn't say stays at this app's default.
        assert!(!dir.path().join(format!("{SIDEBAR}show_branch.json")).exists());
    }

    #[test]
    fn what_you_changed_here_stays() {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join(format!("{SIDEBAR}sort.json"));
        std::fs::write(&mine, "\"updated\"").unwrap();
        carry_into(dir.path(), &json!({ "sidebarSort": "created", "sidebarCompact": false }));
        assert_eq!(read(dir.path(), "sort"), json!("updated"));
        assert_eq!(read(dir.path(), "compact"), json!(false));
    }

    #[test]
    fn the_values_from_before_the_rebrand_come_across_once() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        let state = dir.path().join("new").join("script-state").join("app.luau");
        let old_state = old.join("script-state").join("app.luau");
        std::fs::create_dir_all(old_state.with_file_name("look.luau")).unwrap();
        std::fs::write(
            old_state.with_file_name("look.luau").join("accent.json"),
            "\"orange\"",
        )
        .unwrap();
        let retired = |_: &str| Some(old_state.clone());
        carry_persisted(retired, Some(&state));
        assert_eq!(
            std::fs::read_to_string(state.with_file_name("look.luau").join("accent.json")).unwrap(),
            "\"orange\""
        );
        // Later launches: this app's own value stays, whatever the old folder says.
        std::fs::write(
            state.with_file_name("look.luau").join("accent.json"),
            "\"blue\"",
        )
        .unwrap();
        std::fs::write(
            old_state.with_file_name("look.luau").join("accent.json"),
            "\"pink\"",
        )
        .unwrap();
        carry_persisted(retired, Some(&state));
        assert_eq!(
            std::fs::read_to_string(state.with_file_name("look.luau").join("accent.json")).unwrap(),
            "\"blue\""
        );
    }

    #[test]
    fn a_launch_with_nothing_to_carry_is_still_fine() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("new").join("script-state").join("app.luau");
        carry_persisted(|_| None, Some(&state));
        carry_persisted(|_| None, None);
        assert!(!state.exists());
    }

    #[test]
    fn no_file_or_a_broken_one_carries_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        carry(Some(&dir.path().join("missing.json")), Some(&state));
        assert!(!state.exists());
        let broken = dir.path().join("broken.json");
        std::fs::write(&broken, "{").unwrap();
        carry(Some(&broken), Some(&state));
        assert!(!state.exists());
    }
}
