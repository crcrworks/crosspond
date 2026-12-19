//! The page's scripts, run for real (issue #472).
//!
//! `script::BASE`, `SNAPSHOT` and `ACT` are the whole of what a page is asked
//! to do, and a test that stubs the page's answer cannot catch a script that
//! does not run. So this runs them the way a page would: `BASE` first, then
//! `SNAPSHOT` on a small DOM built in Node, then an `ACT` on a ref it handed
//! out, and an `ACT` after the DOM moved (the observer's bump) — which must be
//! refused as stale.
//!
//! Node is needed (the harness's own Cursor-shim tests need it too). The DOM
//! is written out below: elements, attributes, children, events and the one
//! observer hook `BASE` installs.

use std::process::Stdio;

use zeron_browser::{ACT, BASE, SNAPSHOT, parse_snapshot};

/// The minimum a page needs for the scripts: elements with attributes, text,
/// children and events; a document; the observers and events `BASE`/`ACT`
/// name.
const DOM: &str = r#"
class Node_ {
  constructor(tagName) {
    this.tagName = String(tagName).toUpperCase();
    this.attributes = new Map();
    this.children = [];
    this.childNodes = [];
    this.parentElement = null;
    this.listeners = new Map();
    this.textContent = '';
    this.disabled = false;
    this.required = false;
    this.checked = false;
    this.hidden = false;
    this.value = '';
    this.type = '';
    this.form = null;
    this.bounds = null;
  }
  get isConnected() { return this.connected !== false; }
  getAttribute(name) { return this.attributes.has(name) ? this.attributes.get(name) : null; }
  setAttribute(name, value) { this.attributes.set(name, String(value)); }
  hasAttribute(name) { return this.attributes.has(name); }
  get labels() { return undefined; }
  // (A page's words, as `document.body.innerText` reads them: this element's
  // own text and its subtree's.)
  get innerText() {
    return [this.textContent, ...this.childNodes.map((child) => (child.nodeType === 3 ? child.textContent : child.innerText || ''))].filter(Boolean).join(' ');
  }
  focus() { this.focused = true; }
  scrollIntoView() {}
  scrollBy() {}
  getBoundingClientRect() {
    const b = this.bounds || { left: 0, top: 0, width: 10, height: 10 };
    return { left: b.left, top: b.top, width: b.width, height: b.height,
      right: b.right !== undefined ? b.right : b.left + b.width,
      bottom: b.bottom !== undefined ? b.bottom : b.top + b.height };
  }
  addEventListener(type, fn) { this.listeners.set(type, fn); }
  dispatchEvent(event) {
    const fn = this.listeners.get(event.type);
    if (fn) fn(event);
    return true;
  }
  append(child) {
    child.parentElement = this;
    this.children.push(child);
    this.childNodes.push(child);
    if (this.tagName === 'BODY') document_.children.push(child);
    return child;
  }
  // (A text, as a real element has it: `nameOf` reads its own text nodes.)
  set text(text) {
    this.childNodes.push({ nodeType: 3, textContent: text });
    this.textContent = text;
  }
}
const document_ = new Node_('html');
document_.body = new Node_('body');
document_.documentElement = document_;
document_.title = 'Example';
document_.readyState = 'complete';
document_.getElementById = () => null;
document_.querySelectorAll = () => [];
document_.documentElement.clientWidth = 1024;
document_.documentElement.clientHeight = 768;
const window_ = { scrollBy() {}, __zeronBrowser: undefined, innerWidth: 1024, innerHeight: 768 };
const location_ = { href: 'https://example.test/' };
const getComputedStyle = () => ({ display: 'block', visibility: 'visible' });
class Observer { constructor(fn) { this.fn = fn; } observe() { observers.push(this); } }
const observers = [];
const events = [];
class Event_ { constructor(type, init) { this.type = type; Object.assign(this, init || {}); } }
for (const [name, base] of [['MouseEvent', Event_], ['PointerEvent', Event_], ['KeyboardEvent', Event_], ['Event', Event_]]) {
  globalThis[name] = class extends base { constructor(type, init) { super(type, init); events.push({ type, key: (init || {}).key }); } };
}
globalThis.window = window_;
globalThis.location = location_;
globalThis.document = document_;
globalThis.getComputedStyle = getComputedStyle;
globalThis.MutationObserver = Observer;
globalThis.HTMLTextAreaElement = class {};
globalThis.HTMLSelectElement = class {};
globalThis.HTMLInputElement = class {
  constructor() { this._value = ''; }
  get value() { return this._value; }
  set value(v) { this._value = v; }
};
globalThis.CSS = { escape: (s) => s };
"#;

/// A small page: a heading, a Save button and a password field.
const MINI_BODY: &str = r#"
const body = document_.body;
const heading = body.append(new Node_('h1'));
heading.text = 'Settings';
const saveButton = body.append(new Node_('button'));
saveButton.text = 'Save';
const password = body.append(new Node_('input'));
password.type = 'password';
password.setAttribute('type', 'password');
password.setAttribute('aria-label', 'Password');
"#;

/// A navigation/wrapper-heavy page: hundreds of bare div/span wrappers before
/// the real main-area controls, and an offscreen control before main.
const HEAVY_BODY: &str = r#"
const body = document_.body;
for (let i = 0; i < 700; i++) {
  const wrapper = body.append(new Node_('div'));
  const inner = wrapper.append(new Node_('div'));
  const span = inner.append(new Node_('span'));
  span.text = 'nav ' + i;
}
const footer = body.append(new Node_('button'));
footer.text = 'Footer action';
footer.bounds = { left: 0, top: 2000, width: 100, height: 20 };
const main = body.append(new Node_('main'));
const add = main.append(new Node_('button'));
add.text = 'Add rule';
const search = main.append(new Node_('input'));
search.type = 'search';
search.setAttribute('type', 'search');
search.setAttribute('aria-label', 'Search policies');
const policy = main.append(new Node_('p'));
policy.text = 'Policy overview details for Zero Trust.';
"#;

/// More semantic controls than the enumeration budget holds: 300 in the
/// viewport and 200 below it.
const TRUNCATED_BODY: &str = r#"
const body = document_.body;
for (let i = 0; i < 300; i++) {
  const b = body.append(new Node_('button'));
  b.text = 'Action ' + i;
}
for (let i = 0; i < 200; i++) {
  const b = body.append(new Node_('button'));
  b.text = 'Footer ' + i;
  b.bounds = { left: 0, top: 2000, width: 100, height: 20 };
}
"#;

/// More in-viewport matches than the 400-node enumeration budget, with nothing
/// else: the scan and text budgets must keep going after the list is full.
const IN_VIEW_FILL_BODY: &str = r#"
const body = document_.body;
for (let i = 0; i < 500; i++) {
  const b = body.append(new Node_('button'));
  b.text = 'Action ' + i;
}
"#;

/// What the test asks the page, in order, and what it prints.
const RUN: &str = r#"
const results = [];
const run = (script) => eval(script);
// (BASE first, exactly as the host runs it: a page has no refs' home until
// then.)
run(BASE);
const first = JSON.parse(run(window.__snapshot()));
results.push({ what: 'snapshot', nodes: first.nodes.map((n) => ({ ref: n.ref, role: n.role, name: n.name, sensitive: n.sensitive, states: n.states, kind: n.kind })), text: first.text, generation: first.generation });
// A second snapshot is not a new generation: the nodes still in the page keep
// the refs they had, and those refs still act.
const second = JSON.parse(run(window.__snapshot()));
const firstSave = first.nodes.find((n) => n.name === 'Save');
const secondSave = second.nodes.find((n) => n.name === 'Save');
results.push({ what: 'stable', sameGeneration: second.generation === first.generation, sameRef: secondSave.ref === firstSave.ref, nodes: second.nodes.length });
const clicked = JSON.parse(run(window.__substitute(ACT, { action: 'click', ref: firstSave.ref, generation: first.generation })));
results.push({ what: 'click', ok: clicked.ok, changed: clicked.changed, said: clicked.said });
// The element is still there but now says something else: the ref is stale
// because its node changed, not because a snapshot was taken.
saveButton.childNodes = [{ nodeType: 3, textContent: 'Delete' }];
saveButton.textContent = 'Delete';
const changedNode = JSON.parse(run(window.__substitute(ACT, { action: 'click', ref: firstSave.ref, generation: second.generation })));
results.push({ what: 'changed', ok: changedNode.ok, error: changedNode.error, stale: changedNode.stale, generation: changedNode.generation });
// A node that left the page: the ref is stale because the node is gone, and
// the live generation is named.
saveButton.connected = false;
const gone = JSON.parse(run(window.__substitute(ACT, { action: 'click', ref: firstSave.ref, generation: second.generation })));
results.push({ what: 'gone', ok: gone.ok, error: gone.error, stale: gone.stale, generation: gone.generation });
saveButton.connected = true;
// The document was replaced (a navigation, as `bump` stands in for): every
// ref of the old document is stale.
window.__zeronBrowser.bump();
const after = JSON.parse(run(window.__substitute(ACT, { action: 'click', ref: firstSave.ref, generation: second.generation })));
results.push({ what: 'stale', ok: after.ok, error: after.error, stale: after.stale, generation: after.generation });
// A fill at the password field's ref is the caller's to refuse: the page's
// script types what it is told, so the check is the registry's — but its
// snapshot must still say the node is a person's.
const secret = first.nodes.find((n) => n.name === 'Password');
results.push({ what: 'password', sensitive: secret.sensitive, states: secret.states, kind: secret.kind });
// A fresh snapshot after the document moved: the refs are new, and the
// generation moved.
const third = JSON.parse(run(window.__snapshot()));
results.push({ what: 'again', generation: third.generation, nodes: third.nodes.length });
// The polls a `wait` runs name no ref: armed at `null` they are never stale
// (a poll armed at a generation of its own would answer "refs went stale"
// on every page whose generation is not that one).
const page = window.__zeronBrowser.generation;
const waitText = JSON.parse(run(window.__substitute(ACT, { action: 'text', text: 'Settings', generation: undefined })));
results.push({ what: 'wait-text', ok: waitText.ok, found: waitText.found, page });
const waitSettled = JSON.parse(run(window.__substitute(ACT, { action: 'settled', generation: undefined })));
results.push({ what: 'wait-settled', ok: waitSettled.ok, found: waitSettled.found });
// (The same polls armed at a stale generation are refused: which is why the
// host must not arm them.)
const stalePoll = JSON.parse(run(window.__substitute(ACT, { action: 'text', text: 'Settings', generation: 0 })));
results.push({ what: 'wait-stale', ok: stalePoll.ok, error: stalePoll.error });
console.log(JSON.stringify(results));
"#;

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The page's scripts, run in node over a DOM body built from [`DOM`].
fn run_in_node(body: &str, run: &str) -> serde_json::Value {
    let substitute = r#"
const __quote = (value) => (value === null || value === undefined ? 'null' : JSON.stringify(value));
window.__substitute = (script, { action, ref, text, generation }) => {
  const quote = __quote;
  return script
    .replace('%GENERATION%', generation === undefined ? 'null' : String(generation))
    .replace('%ACTION%', quote(action))
    .replace('%REF%', quote(ref))
    .replace('%TEXT%', quote(text))
    .replace('%KEY%', 'null')
    .replace('%DIRECTION%', 'null')
    .replace('%CLEAR%', 'true')
    .replace('%TIMES%', '3')
    .replace('%AMOUNT%', '400');
};
window.__snapshot = (filters = {}) => SNAPSHOT
  .replace('%SCOPE%', __quote(filters.scope))
  .replace('%ROLE%', __quote(filters.role))
  .replace('%NAME_CONTAINS%', __quote(filters.nameContains));
"#;
    let program = format!(
        "{DOM}\n{body}\nconst BASE = {base:?};\nconst SNAPSHOT = {snapshot:?};\nconst ACT = {act:?};\n{substitute}\n{run}",
        base = BASE,
        snapshot = SNAPSHOT,
        act = ACT,
    );
    let output = std::process::Command::new("node")
        .arg("--eval")
        .arg(program)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("node runs the page's scripts");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(output.status.success(), "the scripts did not run: {stderr}\n{stdout}");
    serde_json::from_str(stdout.trim()).expect("the run's results")
}

/// The page's scripts, run in node over a small DOM.
#[test]
fn the_scripts_read_act_and_retire_a_ref_on_a_real_dom() {
    if !node_available() {
        eprintln!("browser: node isn't installed, so the page's scripts weren't run");
        return;
    }
    let results = run_in_node(MINI_BODY, RUN);

    // A snapshot reads the page: the heading, Save and the password field,
    // each with a ref; the password marked a person's.
    let snapshot = &results[0];
    assert_eq!(snapshot["what"], "snapshot");
    let nodes = snapshot["nodes"].as_array().unwrap();
    assert!(nodes.len() >= 3, "the page's nodes: {nodes:?}");
    assert!(
        nodes
            .iter()
            .any(|node| node["name"] == "Save" && node["role"] == "button"),
        "the Save button is a node: {nodes:?}"
    );
    let password = nodes
        .iter()
        .find(|node| node["name"] == "Password")
        .expect("the password field");
    assert_eq!(password["sensitive"], true);
    assert!(
        password["states"]
            .as_array()
            .unwrap()
            .iter()
            .any(|state| state == "password")
    );
    assert_eq!(password["kind"], "password", "the field's kind: {password}");
    assert!(snapshot["generation"].as_u64().unwrap_or(0) > 0);
    let generation = snapshot["generation"].as_u64().unwrap();
    let text = snapshot["text"].as_str().unwrap_or_default();
    assert!(text.contains("Settings") && text.contains("Save"), "body text missing: {text}");
    assert!(!text.contains("Password"), "a field's label/value leaked into body text: {text}");

    // A second snapshot is the same generation, and the Save button's ref is
    // the one the first snapshot gave: a snapshot does not retire refs.
    let stable = &results[1];
    assert_eq!(
        stable["sameGeneration"], true,
        "a snapshot advanced the page generation: {stable}"
    );
    assert_eq!(
        stable["sameRef"], true,
        "a snapshot reissued a stable node's ref: {stable}"
    );

    // The first snapshot's ref still acts after the second snapshot.
    let click = &results[2];
    assert_eq!(click["ok"], true, "the click after a re-snapshot: {click}");
    assert_eq!(
        click["said"],
        "clicked ".to_owned()
            + nodes.iter().find(|n| n["name"] == "Save").unwrap()["ref"]
                .as_str()
                .unwrap()
    );

    // The same element with a different name is its node changing, not the
    // snapshot.
    let changed = &results[3];
    assert_eq!(
        changed["ok"], false,
        "an element whose name changed: {changed}"
    );
    assert_eq!(changed["stale"], "node-changed", "{changed}");

    // A node that left the page: stale for that reason, with the live
    // generation named.
    let gone = &results[4];
    assert_eq!(gone["ok"], false, "a node that left the page: {gone}");
    assert_eq!(gone["stale"], "node-gone", "{gone}");
    assert_eq!(gone["generation"].as_u64().unwrap(), generation, "{gone}");

    // A replaced document retires every ref of the old one.
    let stale = &results[5];
    assert_eq!(
        stale["ok"], false,
        "a ref after the document moved: {stale}"
    );
    assert_eq!(stale["stale"], "document-changed", "{stale}");
    assert!(
        stale["generation"].as_u64().unwrap() > generation,
        "{stale}"
    );

    // A fresh snapshot has a later generation and its nodes again.
    let again = &results[7];
    assert!(
        again["generation"].as_u64().unwrap() > generation,
        "a new snapshot's generation: {again}"
    );
    assert!(again["nodes"].as_u64().unwrap() >= 3);

    // A `wait`'s polls name no ref, so they are unarmed (`null`) and are
    // never refused on a generation: `wait` works on a page whose
    // generation has moved.
    let wait_text = &results[8];
    assert_eq!(wait_text["ok"], true, "an unarmed text poll: {wait_text}");
    assert_eq!(
        wait_text["found"], true,
        "the text is on the page: {wait_text}"
    );
    assert!(wait_text["page"].as_u64().unwrap() >= 1);
    let wait_settled = &results[9];
    assert_eq!(
        wait_settled["ok"], true,
        "an unarmed settled poll: {wait_settled}"
    );
    assert_eq!(
        wait_settled["found"], true,
        "a page that is complete has settled: {wait_settled}"
    );
    // (Armed at a stale generation the same poll is refused — the bug the
    // fix removed, and what a test that only armed it would see.)
    let wait_stale = &results[10];
    assert_eq!(
        wait_stale["ok"], false,
        "a poll armed at a stale generation: {wait_stale}"
    );
    assert!(
        wait_stale["error"]
            .as_str()
            .unwrap_or_default()
            .contains("stale")
    );
}

/// A wrapper-heavy navigation page must not spend its enumeration budget on
/// bare div/span wrappers: the main-area controls are reachable unfiltered,
/// filters narrow them further, body text is a separate channel, and the ref
/// a snapshot hands out still acts.
#[test]
fn a_wrapper_heavy_page_filters_reads_text_and_acts_on_a_ref() {
    if !node_available() {
        eprintln!("browser: node isn't installed, so the page's scripts weren't run");
        return;
    }
    let run = r#"
const results = [];
const run = (script) => eval(script);
run(BASE);
const plain = JSON.parse(run(window.__snapshot()));
const addNode = plain.nodes.find((n) => n.name === 'Add rule');
const mainNode = plain.nodes.find((n) => n.role === 'main');
results.push({
  what: 'plain',
  nodes: plain.nodes.map((n) => ({ role: n.role, name: n.name, inView: n.inView })),
  text: plain.text,
  truncated: plain.truncated,
  scanned: plain.scanned,
  matched: plain.matched,
  inView: plain.inView,
  outsideView: plain.outsideView,
  addRef: addNode ? addNode.ref : null,
  mainRef: mainNode ? mainNode.ref : null,
  order: plain.nodes.map((n) => n.name),
  generation: plain.generation,
});
const byRole = JSON.parse(run(window.__snapshot({ role: 'button' })));
results.push({ what: 'role', roles: byRole.nodes.map((n) => n.role), names: byRole.nodes.map((n) => n.name) });
const byName = JSON.parse(run(window.__snapshot({ nameContains: 'add RULE' })));
results.push({ what: 'name', names: byName.nodes.map((n) => n.name), roles: byName.nodes.map((n) => n.role) });
const byLandmark = JSON.parse(run(window.__snapshot({ scope: 'main' })));
results.push({ what: 'landmark', names: byLandmark.nodes.map((n) => n.name) });
const byScopeRef = JSON.parse(run(window.__snapshot({ scope: mainNode ? mainNode.ref : null })));
results.push({ what: 'scope-ref', names: byScopeRef.nodes.map((n) => n.name) });
const byBoth = JSON.parse(run(window.__snapshot({ scope: mainNode ? mainNode.ref : null, role: 'button', nameContains: 'Add' })));
results.push({ what: 'both', names: byBoth.nodes.map((n) => n.name) });
const clicked = JSON.parse(run(window.__substitute(ACT, { action: 'click', ref: addNode ? addNode.ref : null, generation: plain.generation })));
results.push({ what: 'click', ok: clicked.ok, said: clicked.said });
console.log(JSON.stringify(results));
"#;
    let results = run_in_node(HEAVY_BODY, run);
    let plain = &results[0];
    assert_eq!(plain["what"], "plain");
    assert_eq!(plain["truncated"], false, "{plain}");
    assert!(plain["scanned"].as_u64().unwrap() >= 2000, "wrappers were scanned past: {plain}");
    let nodes = plain["nodes"].as_array().unwrap();
    assert!(nodes.len() < 400, "the wrappers spent the enumeration budget: {plain}");
    assert!(
        nodes.iter().all(|n| !matches!(n["role"].as_str(), Some("div" | "span" | "p"))),
        "a bare wrapper was enumerated: {nodes:?}"
    );
    assert!(
        nodes.iter().any(|n| n["name"] == "Add rule" && n["role"] == "button"),
        "the main-area button is missing unfiltered: {nodes:?}"
    );
    let order = plain["order"].as_array().unwrap().iter().filter_map(|n| n.as_str()).collect::<Vec<_>>();
    let add_at = order.iter().position(|name| *name == "Add rule").expect("Add rule listed");
    let footer_at = order.iter().position(|name| *name == "Footer action").expect("Footer action listed");
    assert!(add_at < footer_at, "viewport elements must come before offscreen ones: {order:?}");
    assert!(plain["inView"].as_u64().unwrap() >= 2, "{plain}");
    assert!(plain["outsideView"].as_u64().unwrap() >= 1, "{plain}");
    let text = plain["text"].as_str().unwrap_or_default();
    assert!(text.contains("Policy overview details for Zero Trust."), "body text missing: {text}");
    assert!(text.contains("Footer action"), "body text missing outside text: {text}");
    assert!(text.contains("nav 0"), "wrapper text should be readable in the text channel: {text}");

    assert_eq!(results[1]["what"], "role");
    assert_eq!(results[1]["roles"], serde_json::json!(["button", "button"]), "{}", results[1]);
    assert!(
        results[1]["names"].as_array().unwrap().iter().any(|n| n == "Add rule"),
        "{}",
        results[1]
    );
    assert_eq!(results[2]["what"], "name");
    assert_eq!(results[2]["names"], serde_json::json!(["Add rule"]), "{}", results[2]);
    assert_eq!(results[3]["what"], "landmark");
    let landmark_names = results[3]["names"].as_array().unwrap().iter().filter_map(|n| n.as_str()).collect::<Vec<_>>();
    assert!(landmark_names.contains(&"Add rule"), "{landmark_names:?}");
    assert!(!landmark_names.contains(&"Footer action"), "scope=main leaked outside main: {landmark_names:?}");
    let scope_ref_names = results[4]["names"].as_array().unwrap().iter().filter_map(|n| n.as_str()).collect::<Vec<_>>();
    assert_eq!(scope_ref_names, landmark_names, "scope by ref and landmark subtree differ");
    assert_eq!(results[5]["names"], serde_json::json!(["Add rule"]), "{}", results[5]);
    assert_eq!(results[6]["what"], "click");
    assert_eq!(results[6]["ok"], true, "the filtered/listed ref did not act: {}", results[6]);
    assert!(results[6]["said"].as_str().unwrap_or_default().starts_with("clicked "), "{}", results[6]);
}

/// Truncation names the scan and match totals, the viewport split, and how to
/// narrow the next snapshot.
#[test]
fn a_truncated_snapshot_reports_totals_viewport_split_and_hints() {
    if !node_available() {
        eprintln!("browser: node isn't installed, so the page's scripts weren't run");
        return;
    }
    let run = r#"
const results = [];
const run = (script) => eval(script);
run(BASE);
const all = JSON.parse(run(window.__snapshot()));
const narrowed = JSON.parse(run(window.__snapshot({ nameContains: 'Action 299' })));
results.push({ what: 'all', snapshot: all });
results.push({ what: 'narrowed', snapshot: narrowed });
console.log(JSON.stringify(results));
"#;
    let results = run_in_node(TRUNCATED_BODY, run);
    let all = &results[0]["snapshot"];
    assert_eq!(results[0]["what"], "all");
    assert_eq!(all["nodes"].as_array().unwrap().len(), 400, "{all}");
    assert_eq!(all["truncated"], true, "{all}");
    assert!(all["scanned"].as_u64().unwrap() >= 500, "{all}");
    assert!(all["matched"].as_u64().unwrap() >= 500, "{all}");
    assert_eq!(all["inView"], 300, "{all}");
    assert_eq!(all["outsideView"], 100, "{all}");
    let parsed = parse_snapshot("tab-1", &serde_json::to_string(all).unwrap()).unwrap();
    assert_eq!(parsed.nodes.len(), 400);
    assert!(parsed.truncated);
    assert_eq!(parsed.scanned, all["scanned"].as_u64().unwrap() as u32);
    assert_eq!(parsed.in_view, 300);
    assert_eq!(parsed.outside_view, 100);
    let hint = parsed.hint.expect("a truncated snapshot says how to narrow");
    assert!(hint.contains("scanned"), "{hint}");
    assert!(hint.contains("300 in viewport"), "{hint}");
    assert!(hint.contains("100 outside"), "{hint}");
    assert!(hint.contains("scope"), "{hint}");
    assert!(hint.contains("role"), "{hint}");
    assert!(hint.contains("nameContains"), "{hint}");
    assert!(hint.contains("scroll"), "{hint}");

    let narrowed = &results[1]["snapshot"];
    let parsed_narrowed = parse_snapshot("tab-1", &serde_json::to_string(narrowed).unwrap()).unwrap();
    assert_eq!(parsed_narrowed.nodes.len(), 1);
    assert_eq!(parsed_narrowed.nodes[0].name, "Action 299");
    assert!(!parsed_narrowed.truncated, "{narrowed}");
    assert!(parsed_narrowed.hint.is_none());
}

/// When the viewport alone fills the 400-node list, the walk must still scan
/// to the scan budget, count every match and collect the rest of the text.
#[test]
fn a_full_viewport_list_does_not_stop_the_scan_or_the_text_channel() {
    if !node_available() {
        eprintln!("browser: node isn't installed, so the page's scripts weren't run");
        return;
    }
    let run = r#"
const results = [];
const run = (script) => eval(script);
run(BASE);
const all = JSON.parse(run(window.__snapshot()));
const narrowed = JSON.parse(run(window.__snapshot({ nameContains: 'Action 499' })));
results.push({ what: 'all', snapshot: all });
results.push({ what: 'narrowed', snapshot: narrowed });
console.log(JSON.stringify(results));
"#;
    let results = run_in_node(IN_VIEW_FILL_BODY, run);
    let all = &results[0]["snapshot"];
    assert_eq!(all["nodes"].as_array().unwrap().len(), 400, "{all}");
    assert_eq!(all["truncated"], true, "{all}");
    assert!(all["scanned"].as_u64().unwrap() >= 500, "{all}");
    assert_eq!(all["matched"], 500, "{all}");
    assert_eq!(all["inView"], 400, "{all}");
    assert_eq!(all["outsideView"], 0, "{all}");
    let parsed = parse_snapshot("tab-1", &serde_json::to_string(all).unwrap()).unwrap();
    assert_eq!(parsed.nodes.len(), 400);
    assert_eq!(parsed.scanned, all["scanned"].as_u64().unwrap() as u32);
    assert_eq!(parsed.matched, 500);
    assert_eq!(parsed.in_view, 400);
    assert_eq!(parsed.outside_view, 0);
    let hint = parsed.hint.expect("a truncated snapshot says how to narrow");
    assert!(hint.contains("500 matched"), "{hint}");
    assert!(hint.contains("400 in viewport"), "{hint}");
    assert!(!hint.contains("401"), "{hint}");
    assert!(parsed.text.contains("Action 0"), "{}", parsed.text);
    assert!(
        parsed.text.contains("Action 499"),
        "text after the 400-node cap was not collected: {}",
        parsed.text
    );

    let narrowed = &results[1]["snapshot"];
    let parsed_narrowed = parse_snapshot("tab-1", &serde_json::to_string(narrowed).unwrap()).unwrap();
    assert_eq!(parsed_narrowed.nodes.len(), 1);
    assert_eq!(parsed_narrowed.nodes[0].name, "Action 499");
    assert!(!parsed_narrowed.truncated, "{narrowed}");
    assert!(parsed_narrowed.hint.is_none());
}
