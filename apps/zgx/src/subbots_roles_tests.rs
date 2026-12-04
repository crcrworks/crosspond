//! What a bot's pane shows for its roles (issues #307 and #310): the fold from
//! the workflow templates' own answers (`bots.roles`) to the rows, so a role's
//! source is one fact per role — every template that asks for it, in the
//! library's order — and the same answer grouped by template, one section per
//! workflow the bot carries, with nothing invented for a shape this device did
//! not write.
use serde_json::json;

use crate::subbots::{role_sections_of, roles_of};

/// One entry per role, each with the templates that name it, bundled first.
#[test]
fn two_templates_naming_one_role_say_both() {
    let found = json!({
        "templates": [
            {
                "id": "development",
                "contracts": [{ "stage": "implement", "role": "implementer" }, { "stage": "review", "role": "reviewer" }],
            },
            {
                "id": "music",
                "contracts": [{ "stage": "compose", "role": "composer" }, { "stage": "review", "role": "reviewer" }],
            },
        ],
    });
    let roles = roles_of(&found);
    assert_eq!(
        roles,
        vec![
            json!({ "role": "implementer", "templates": ["development"] }),
            json!({ "role": "reviewer", "templates": ["development", "music"] }),
            json!({ "role": "composer", "templates": ["music"] }),
        ],
        "the reviewer is asked for twice, and says so: {roles:?}"
    );
}

/// A bot's own YAML beside the bundled `development`: the role keeps one entry,
/// and the bundled template stays first in its list.
#[test]
fn a_bots_own_template_stands_beside_the_bundled_one() {
    let found = json!({
        "templates": [
            { "id": "development", "contracts": [{ "role": "implementer" }] },
            { "id": "arena", "contracts": [{ "role": "implementer" }, { "role": "judge" }] },
        ],
    });
    let roles = roles_of(&found);
    assert_eq!(
        roles[0],
        json!({ "role": "implementer", "templates": ["development", "arena"] }),
        "{roles:?}"
    );
    assert_eq!(roles[1], json!({ "role": "judge", "templates": ["arena"] }));
}

/// The same role spelled two ways is one role a person binds: no template
/// repeats in a row, and a case difference does not split it.
#[test]
fn one_role_is_one_entry_whatever_case_and_however_often() {
    let found = json!({
        "templates": [
            { "id": "development", "contracts": [{ "role": "Reviewer" }, { "role": "reviewer" }] },
            { "id": "development", "contracts": [{ "role": "REVIEWER" }] },
        ],
    });
    let roles = roles_of(&found);
    assert_eq!(
        roles,
        vec![json!({ "role": "Reviewer", "templates": ["development"] })],
        "{roles:?}"
    );
}

/// Shapes this device did not write are skipped, not panicked on (the rest of
/// the file reads missing fields leniently too).
#[test]
fn shapes_without_a_role_or_a_template_are_skipped() {
    for found in [
        json!({}),
        json!({ "templates": null }),
        json!({ "templates": [null, 3, "development"] }),
        json!({ "templates": [{ "contracts": [{ "role": "implementer" }] }] }),
        json!({ "templates": [{ "id": "  " }, { "id": "development", "contracts": "none" }] }),
        json!({ "templates": [{ "id": "development", "contracts": [null, {}, { "role": "   " }] }] }),
    ] {
        assert_eq!(roles_of(&found), Vec::<serde_json::Value>::new(), "{found}");
    }
}

/// The same answer grouped the way the pane shows it (issue #310): one section
/// per template the bot carries, the template's own roles in its own order, the
/// bundled one first and said to be bundled.
#[test]
fn sections_follow_the_templates_the_bot_carries() {
    let found = json!({
        "templates": [
            {
                "id": "development",
                "title": "Development",
                "bundled": true,
                "contracts": [{ "role": "implementer" }, { "role": "reviewer" }],
            },
            {
                "id": "music",
                "title": "Music",
                "contracts": [{ "role": "composer" }, { "role": "Reviewer" }],
            },
        ],
    });
    assert_eq!(
        role_sections_of(&found),
        vec![
            json!({
                "id": "development",
                "title": "Development",
                "bundled": true,
                "roles": ["implementer", "reviewer"],
            }),
            json!({ "id": "music", "title": "Music", "bundled": false, "roles": ["composer", "Reviewer"] }),
        ]
    );
}

/// A template that names no role makes no section — a heading with nothing under
/// it is not a section — and a template the library repeats says its roles once,
/// under the first spelling of its id.
#[test]
fn a_template_without_roles_is_not_a_section() {
    let found = json!({
        "templates": [
            { "id": "development", "contracts": [] },
            {
                "id": "music",
                "title": "Music",
                "contracts": [{ "role": "composer" }, { "role": "composer" }],
            },
            { "id": "Music", "contracts": [{ "role": "judge" }] },
            { "id": "  ", "contracts": [{ "role": "judge" }] },
        ],
    });
    assert_eq!(
        role_sections_of(&found),
        vec![json!({ "id": "music", "title": "Music", "bundled": false, "roles": ["composer"] })]
    );
}

/// Shapes this device did not write are skipped here too, not panicked on.
#[test]
fn sections_read_leniently() {
    for found in [
        json!({}),
        json!({ "templates": null }),
        json!({ "templates": [null, 3, "development"] }),
        json!({ "templates": [{ "contracts": [{ "role": "implementer" }] }] }),
        json!({ "templates": [{ "id": "development", "contracts": [null, {}, { "role": "  " }] }] }),
    ] {
        assert_eq!(role_sections_of(&found), Vec::<serde_json::Value>::new(), "{found}");
    }
}
