//! What a bot's pane says each role comes from (issue #307): the fold from the
//! workflow templates' own answers (`bots.roles`) to the rows, so a role's
//! source is one fact per role — every template that asks for it, in the
//! library's order, and nothing invented for a shape this device did not write.
use serde_json::json;

use crate::subbots::roles_of;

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
