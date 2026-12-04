//! What a bot's pane shows for its roles (issues #307 and #310): the workflow
//! templates' own answer (`bots.roles`) grouped by template — one section per
//! workflow the bot carries, with nothing invented for a shape this device did
//! not write.
use serde_json::json;

use crate::subbots::role_sections_of;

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
