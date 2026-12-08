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

use zeron_browser::{ACT, BASE, SNAPSHOT};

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
  }
  get isConnected() { return true; }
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
  getBoundingClientRect() { return { left: 0, top: 0, width: 10, height: 10 }; }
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
const window_ = { scrollBy() {}, __zeronBrowser: undefined };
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
// A page: a heading, a Save button and a password field.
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

/// What the test asks the page, in order, and what it prints.
const RUN: &str = r#"
const results = [];
const run = (script) => eval(script);
// (BASE first, exactly as the host runs it: a page has no refs' home until
// then.)
run(BASE);
const first = JSON.parse(run(SNAPSHOT));
results.push({ what: 'snapshot', nodes: first.nodes.map((n) => ({ ref: n.ref, role: n.role, name: n.name, sensitive: n.sensitive, states: n.states, kind: n.kind })), generation: first.generation });
// The Save button's ref, clicked.
const saveNode = first.nodes.find((n) => n.name === 'Save');
const clicked = JSON.parse(run(window.__substitute(ACT, { action: 'click', ref: saveNode.ref, generation: first.generation })));
results.push({ what: 'click', ok: clicked.ok, changed: clicked.changed, said: clicked.said });
// The DOM moved (the observer's bump): the same generation's refs are stale.
window.__zeronBrowser.bump();
const after = JSON.parse(run(window.__substitute(ACT, { action: 'click', ref: saveNode.ref, generation: first.generation })));
results.push({ what: 'stale', ok: after.ok, error: after.error });
// A fill at the password field's ref is the caller's to refuse: the page's
// script types what it is told, so the check is the registry's — but its
// snapshot must still say the node is a person's.
const secret = first.nodes.find((n) => n.name === 'Password');
results.push({ what: 'password', sensitive: secret.sensitive, states: secret.states, kind: secret.kind });
// A fresh snapshot after the bump: the refs are new, and the generation
// moved.
const second = JSON.parse(run(SNAPSHOT));
results.push({ what: 'again', generation: second.generation, nodes: second.nodes.length });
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

/// The page's scripts, run in node over a small DOM.
#[test]
fn the_scripts_read_act_and_retire_a_ref_on_a_real_dom() {
    if !node_available() {
        eprintln!("browser: node isn't installed, so the page's scripts weren't run");
        return;
    }
    let substitute = r#"
window.__substitute = (script, { action, ref, text, generation }) => {
  const quote = (value) => (value === null || value === undefined ? 'null' : JSON.stringify(value));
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
"#;
    let program = format!(
        "{DOM}\nconst BASE = {base:?};\nconst SNAPSHOT = {snapshot:?};\nconst ACT = {act:?};\n{substitute}\n{RUN}",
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
    assert!(
        output.status.success(),
        "the scripts did not run: {stderr}\n{stdout}"
    );
    let results: serde_json::Value = serde_json::from_str(stdout.trim()).expect("the run's results");

    // A snapshot reads the page: the heading, Save and the password field,
    // each with a ref; the password marked a person's.
    let snapshot = &results[0];
    assert_eq!(snapshot["what"], "snapshot");
    let nodes = snapshot["nodes"].as_array().unwrap();
    assert!(nodes.len() >= 3, "the page's nodes: {nodes:?}");
    assert!(
        nodes.iter().any(|node| node["name"] == "Save" && node["role"] == "button"),
        "the Save button is a node: {nodes:?}"
    );
    let password = nodes.iter().find(|node| node["name"] == "Password").expect("the password field");
    assert_eq!(password["sensitive"], true);
    assert!(password["states"].as_array().unwrap().iter().any(|state| state == "password"));
    assert_eq!(password["kind"], "password", "the field's kind: {password}");
    assert!(snapshot["generation"].as_u64().unwrap_or(0) > 0);
    let generation = snapshot["generation"].as_u64().unwrap();

    // A click at the button's ref acts, and says the page changed.
    let click = &results[1];
    assert_eq!(click["ok"], true, "the click: {click}");
    assert_eq!(click["said"], "clicked ".to_owned() + nodes.iter().find(|n| n["name"] == "Save").unwrap()["ref"].as_str().unwrap());

    // After the DOM moved, the same generation's ref is stale.
    let stale = &results[2];
    assert_eq!(stale["ok"], false, "a ref after the DOM moved: {stale}");
    assert!(stale["error"].as_str().unwrap_or_default().contains("stale"), "{stale}");

    // A fresh snapshot has a later generation and its nodes again.
    let again = &results[4];
    assert!(again["generation"].as_u64().unwrap() > generation, "a new snapshot's generation: {again}");
    assert!(again["nodes"].as_u64().unwrap() >= 3);

    // A `wait`'s polls name no ref, so they are unarmed (`null`) and are
    // never refused on a generation: `wait` works on a page whose
    // generation has moved.
    let wait_text = &results[5];
    assert_eq!(wait_text["ok"], true, "an unarmed text poll: {wait_text}");
    assert_eq!(wait_text["found"], true, "the text is on the page: {wait_text}");
    assert!(wait_text["page"].as_u64().unwrap() >= 1);
    let wait_settled = &results[6];
    assert_eq!(wait_settled["ok"], true, "an unarmed settled poll: {wait_settled}");
    assert_eq!(wait_settled["found"], true, "a page that is complete has settled: {wait_settled}");
    // (Armed at a stale generation the same poll is refused — the bug the
    // fix removed, and what a test that only armed it would see.)
    let wait_stale = &results[7];
    assert_eq!(wait_stale["ok"], false, "a poll armed at a stale generation: {wait_stale}");
    assert!(wait_stale["error"].as_str().unwrap_or_default().contains("stale"));
}
