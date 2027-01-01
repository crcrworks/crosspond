//! A mono mark's tile is white, so the mark in it must be authored in ink:
//! `ds/mark.luau` draws a tiled mark from the SVG's own colours (`bare` is the
//! only path `MONO` tints), and `ds/tokens.luau` makes that tile `#ffffff` in
//! both themes. An asset authored `fill="#fff"` is therefore a blank white
//! square — the defect that made every provider mark invisible on Settings →
//! Providers' card until the six `provider-*.svg` files were re-inked
//! (Decision Model spec §6.3, issue #1075).
//!
//! This test is the guard: a new mono mark authored white fails it by name.

use std::{collections::BTreeMap, path::Path};

/// The design system's UI directory, as the app resolves it.
fn ui_dir() -> std::path::PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

/// The `name = "value"` rows of a Luau table literal (`local NAME: … = { … }`)
/// in `source`, read straight from the text: the table is data, and a test that
/// read it through the script host would test the host instead.
fn table_rows(source: &str, table: &str) -> BTreeMap<String, String> {
    let start = source
        .find(&format!("local {table}"))
        .unwrap_or_else(|| panic!("ds/mark.luau has no `local {table}`"));
    let body = &source[start..];
    // (`local MONO: { [Name]: boolean } = { … }`: the literal opens after the
    // `=`, not at the type annotation's brace.)
    let assigned = body.find('=').expect("the table is assigned");
    let open = assigned + body[assigned..].find('{').expect("the table opens");
    let mut depth = 0usize;
    let mut end = body.len();
    for (at, c) in body[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = open + at;
                    break;
                }
            }
            _ => {}
        }
    }
    let body = &body[open + 1..end];
    let mut rows = BTreeMap::new();
    for line in body.lines() {
        let line = line.trim();
        // (A comment row names nothing.)
        if line.is_empty() || line.starts_with("--") {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let key = key
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or(key)
            .trim()
            .trim_matches('"')
            .to_string();
        let value = value.trim().trim_end_matches(',').trim().to_string();
        let value = value
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or(&value)
            .to_string();
        rows.insert(key, value);
    }
    rows
}

/// A colour as a comparable token: lowercase, with no spaces.
fn ink(value: &str) -> String {
    value.trim().to_lowercase().replace(' ', "")
}

/// The white a mono mark's tile is (`ds/tokens.luau`'s `zeron.mark.bg`).
fn is_white(value: &str) -> bool {
    matches!(ink(value).as_str(), "#fff" | "#ffffff" | "white")
}

#[test]
fn a_mono_marks_tile_is_white_so_its_asset_is_authored_in_ink() {
    let ui = ui_dir();
    let mark = std::fs::read_to_string(ui.join("ds/mark.luau")).expect("ds/mark.luau");
    let files = table_rows(&mark, "FILES");
    let mono = table_rows(&mark, "MONO");
    assert!(
        !mono.is_empty(),
        "ds/mark.luau's MONO table parsed as empty — the table's shape changed"
    );
    let mut checked = 0;
    for (name, _) in &mono {
        let file = files
            .get(name)
            .unwrap_or_else(|| panic!("MONO names `{name}`, which FILES does not"));
        // A raster's own colours are not an SVG `fill`: nothing to author.
        if file.ends_with(".png") || file.ends_with(".jpg") {
            continue;
        }
        let path = ui.join("assets/icons").join(format!("{file}.svg"));
        let svg = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let fills: Vec<&str> = svg
            .match_indices("fill=\"")
            .map(|(at, marker)| {
                let rest = &svg[at + marker.len()..];
                rest.split('"').next().unwrap_or_default()
            })
            .collect();
        assert!(
            !fills.is_empty(),
            "{file}.svg has no fill to read: author it in ink"
        );
        for fill in fills {
            assert!(
                !is_white(fill),
                "a mono mark's tile is white — an asset authored white is a blank square; \
                 author it in ink (see provider-gemini): {file}.svg is fill=\"{fill}\""
            );
        }
        checked += 1;
    }
    assert!(checked >= 6, "only {checked} mono marks read: {mono:?}");
}

#[test]
fn the_table_reader_reads_a_comment_and_a_bracketed_key() {
    let source = "-- a header\nlocal FILES: { [Name]: string } = {\n\tclaude = \"claude-mark\",\n\t-- speech\n\t[\"provider-gemini\"] = \"provider-gemini\",\n}\n";
    let rows = table_rows(source, "FILES");
    assert_eq!(rows.get("claude").map(String::as_str), Some("claude-mark"));
    assert_eq!(
        rows.get("provider-gemini").map(String::as_str),
        Some("provider-gemini")
    );
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(is_white("#fff") && is_white("#FFFFFF") && is_white("white"));
    assert!(!is_white("#000000") && !is_white("#26251E") && !is_white("none"));
}
