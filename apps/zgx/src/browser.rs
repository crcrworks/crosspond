//! The browser's pages, as bots' tabs (issue #472): the host half of
//! `zeron_browser`.
//!
//! The panel's browser tab (`ui/screens/panel/browser.luau`) owns `ui.web`
//! pages under the ids `panel-browser-<tab>`, and a bot's tab is one of those
//! ids too (`bot-<owner>-<n>`), made by the scripts' page factory
//! (`screens/panel/browser_bot.luau`). So this file keeps no second registry of
//! controllers: `zeron_browser::Registry` keeps the bot's tabs and their refs,
//! and [`NativePage`] is what it runs them on.
//!
//! **How a Rust call reaches a page.** The scripts own the controllers, so a
//! page's work is the scripts' — through two shared values the app already
//! uses everywhere:
//!
//! - `browser.requests`: what this host asks of the pages (`{ id, web, op,
//!   arg }`), drained by `browser_bot.luau` as an effect;
//! - `browser.answers`: what the pages answered (`{ [id] = { ok, value,
//!   error } }`), written by that script as each op ends;
//! - `browser.pages`: each page's `{ url, title, loading }`, written by the
//!   page's own view (the panel's browser tab writes the ones it shows).
//!
//! Nothing a call says becomes JavaScript: `run` and `eval` carry
//! `zeron_browser::script`'s own constants.
//!
//! **Nothing here listens on a port.** The engine reaches these tabs over the
//! local door this app opens (`zeron_browser::door`, `crate::browser_host`),
//! whose port and bearer are written into the engine's own data dir; a call's
//! work runs on this window's thread, where the pages live, and the answer
//! goes back the same way.
//!
//! **Bounded and typed.** A snapshot is `zeron_proto::browser::Snapshot`: at
//! most `MAX_NODES` nodes with short refs; a ref that went stale is refused
//! with words that say to take a new one; a sensitive node takes no typing;
//! and pages are acted on only through `zeron_browser::script`'s `click`,
//! `fill`, `press` and `scroll`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use serde_json::{Value as Json, json};
use zgx_script::{ScriptHost, Value};

use zeron_browser::{Limits, Page, Pages, Registry};
use zeron_proto::browser::BrowserCall;

/// How long a page's scripts get to answer one request before this host says
/// they did not (a wedged web process must not hold a bot's turn).
const ANSWER_WAIT: Duration = Duration::from_secs(20);

thread_local! {
    /// The page nodes the panel's tabs mounted, by page id: where a picture
    /// is cropped.
    static VIEWS: RefCell<HashMap<String, zgx::scene::NodeId>> = RefCell::new(HashMap::new());
    static HOST: RefCell<Option<Host>> = RefCell::new(None);
    static NEXT_REQUEST: RefCell<u64> = const { RefCell::new(1) };
}

/// A page's state, as `browser.pages` holds it (`{ [web] = { url, title,
/// loading } }`).
#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Where {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    loading: bool,
}

/// What a page tells `zeron_browser::Page`: the shared keys that carry its
/// work to the scripts, and the id it has there.
struct NativePage {
    /// The conversation this tab belongs to (the engine's owner: a chat id).
    #[allow(dead_code)]
    owner: String,
    /// The page's id in the host (`ui.web`'s and the view's).
    web_id: String,
    /// The app's shared values, by the host's key.
    pages: zgx::reactive::Signal<Value>,
    requests: zgx::reactive::Signal<Value>,
    answers: zgx::reactive::Signal<Value>,
}

impl NativePage {
    fn where_(&self) -> Where {
        let pages = self.pages.get();
        let Some(entry) = pages.field(&self.web_id) else {
            return Where::default();
        };
        serde_json::from_str(&entry.to_json()).unwrap_or_default()
    }

    /// Ask the scripts for one op on this page and wait for its answer.
    async fn request(&self, op: &str, arg: Option<&str>) -> Result<String, String> {
        let id = NEXT_REQUEST.with(|next| {
            let id = *next.borrow();
            *next.borrow_mut() = id + 1;
            id
        });
        let id = format!("b{id}");
        let request = json!({
            "id": id,
            "web": self.web_id,
            "op": op,
            "arg": arg,
        });
        append(&self.requests, Value::from_json(&request.to_string()).unwrap_or(Value::Nil));
        let until = std::time::Instant::now() + ANSWER_WAIT;
        loop {
            let answers = self.answers.get();
            if let Some(answer) = answers.field(&id) {
                let ok = answer.field("ok").map(Value::truthy).unwrap_or(false);
                if ok {
                    return Ok(answer
                        .field("value")
                        .map(|value| {
                            if matches!(value, Value::Nil) {
                                "null".into()
                            } else {
                                value.to_json()
                            }
                        })
                        .unwrap_or_else(|| "null".into()));
                }
                return Err(answer
                    .field("error")
                    .map(crate::auth::text)
                    .unwrap_or_else(|| "the page did not do it".into()));
            }
            if std::time::Instant::now() >= until {
                return Err("the page did not answer (its web process may be wedged)".into());
            }
            // (A task on the window's own executor: zgx's timer keeps this
            // window's loop ticking, so the scripts' answer — a later turn —
            // gets one.)
            zgx::timer::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// One entry added to a list the scripts read (`browser.requests`).
fn append(signal: &zgx::reactive::Signal<Value>, value: Value) {
    let mut list: Vec<Value> = match signal.get() {
        Value::List(items) => items.iter().cloned().collect(),
        _ => Vec::new(),
    };
    list.push(value);
    // (The scripts take what they need and write the list back empty: this
    // append is the only writer, so nothing is lost between the two.)
    signal.set(Value::List(Rc::from(list)));
}

#[async_trait::async_trait(?Send)]
impl Page for NativePage {
    fn url(&self) -> String {
        self.where_().url
    }
    fn title(&self) -> Option<String> {
        let title = self.where_().title;
        (!title.is_empty()).then_some(title)
    }
    fn loading(&self) -> bool {
        self.where_().loading
    }
    fn navigate(&self, url: &str) -> Result<(), String> {
        // (A navigation is a command: the scripts take it at once, and the
        // next snapshot waits for the page it lands on.)
        append(
            &self.requests,
            Value::from_json(
                &json!({ "id": null, "web": self.web_id, "op": "load", "arg": url }).to_string(),
            )
            .unwrap_or(Value::Nil),
        );
        Ok(())
    }
    fn reload(&self) -> Result<(), String> {
        append(
            &self.requests,
            Value::from_json(&json!({ "id": null, "web": self.web_id, "op": "reload" }).to_string()).unwrap_or(Value::Nil),
        );
        Ok(())
    }
    fn back(&self) -> Result<(), String> {
        append(
            &self.requests,
            Value::from_json(&json!({ "id": null, "web": self.web_id, "op": "back" }).to_string()).unwrap_or(Value::Nil),
        );
        Ok(())
    }
    fn forward(&self) -> Result<(), String> {
        append(
            &self.requests,
            Value::from_json(&json!({ "id": null, "web": self.web_id, "op": "forward" }).to_string()).unwrap_or(Value::Nil),
        );
        Ok(())
    }
    async fn evaluate(&self, script: &str) -> Result<String, String> {
        self.request("eval", Some(script)).await
    }
    async fn pause(&self, d: Duration) {
        zgx::timer::sleep(d).await;
    }
    fn screenshot(&self, max_side: u32) -> Result<(String, u32, u32), String> {
        let node = VIEWS.with(|views| views.borrow().get(&self.web_id).copied());
        let Some(node) = node else {
            return Err("the page isn't showing in a window: it has no picture to take".into());
        };
        // (The page is a native view: the window's own frame has it where it
        // is, and the host's `picture` action hands that region back.)
        let picture = with(|host| host.picture(node, max_side)).flatten();
        let Some(encoded) = picture else {
            return Err("the window could not take a picture of the page".into());
        };
        decode_picture(&encoded).ok_or_else(|| "the window's picture could not be read".to_owned())
    }
    fn id(&self) -> String {
        self.web_id.clone()
    }
    fn close(&self) {
        VIEWS.with(|views| views.borrow_mut().remove(&self.web_id));
        append(
            &self.requests,
            Value::from_json(&json!({ "id": null, "web": self.web_id, "op": "close" }).to_string()).unwrap_or(Value::Nil),
        );
    }
}

/// `{ png, width, height }`, as the picture is written.
fn decode_picture(encoded: &str) -> Option<(String, u32, u32)> {
    let value: Json = serde_json::from_str(encoded).ok()?;
    Some((
        value.get("png")?.as_str()?.to_owned(),
        value.get("width")?.as_u64()? as u32,
        value.get("height")?.as_u64()? as u32,
    ))
}

struct Host {
    registry: Rc<Registry>,
    /// The window's UI, for a picture of a page (`WeakUi`: dropped with it).
    ui: Option<zgx::widgets::WeakUi>,
}

fn with<T>(work: impl FnOnce(&mut Host) -> T) -> Option<T> {
    HOST.with(|host| host.borrow_mut().as_mut().map(work))
}

/// The window's registry, while it has one (a window's scripts go with it).
pub fn registry() -> Option<Rc<Registry>> {
    with(|host| host.registry.clone())
}

/// A page moved on (a navigation, a DOM swap the page's own observer saw):
/// its snapshot's refs are retired.
pub fn page_changed(web_id: &str) {
    with(|host| host.registry.changed_page(web_id));
}

/// A bot's tab is showing in the panel, or has been switched away from.
pub fn page_shown(web_id: &str, shown: bool) {
    with(|host| host.registry.page_shown(web_id, shown));
}

/// The person put their hands on the tab, or took them off.
pub fn taken_over(web_id: &str, on: bool) {
    with(|host| {
        if on {
            host.registry.take_over_page(web_id);
        } else {
            host.registry.release_page(web_id);
        }
    });
}

/// The page node a tab's view mounted (for a picture's crop), and when it
/// unmounts. The scripts call `browser.view` with each view's node as it
/// mounts; a view that went away is dropped from here with its tab.
#[allow(dead_code)]
pub fn view_mounted(web_id: &str, node: zgx::scene::NodeId) {
    VIEWS.with(|views| {
        views.borrow_mut().insert(web_id.to_owned(), node);
    });
}

#[allow(dead_code)]
pub fn view_unmounted(web_id: &str) {
    VIEWS.with(|views| views.borrow_mut().remove(&web_id.to_owned()));
}

/// The shared keys the host and `screens/panel/browser_bot.luau` speak on.
pub const PAGES: &str = "browser.pages";
pub const REQUESTS: &str = "browser.requests";
pub const ANSWERS: &str = "browser.answers";

/// Install the browser: the registry, and the one host function a picture
/// needs (the rest of the work is the scripts', through the shared keys).
pub fn install(cx: &mut zgx_desktop::WindowContext, host: &ScriptHost) {
    let ui = cx.ui.downgrade();
    // (The scripts' shapes: a map for the pages and the answers, a list for
    // the requests. The first script to ask makes the value, so both ends
    // start from the same one.)
    let pages = host.shared(PAGES, Value::Map(Rc::from([]))).signal();
    let requests = host.shared(REQUESTS, Value::List(Rc::from([]))).signal();
    let answers = host.shared(ANSWERS, Value::Map(Rc::from([]))).signal();
    // (The scripts' answers are read by id and removed as they are taken:
    // the signal is theirs to write, this side reads it.)
    let make_pages: Pages = {
        Rc::new(move |owner: &str, call: &BrowserCall| {
            let url = call.url.clone().unwrap_or_default();
            if !allowed(&url) {
                return Err(format!("`{url}` is not an http(s) address a bot may open"));
            }
            let web_id = format!("bot-{}-{}", short(owner), next_page());
            // The page itself is the scripts' to make (they own `ui.web`):
            // this is the id the host and the panel agree on, and the
            // request list hands it over (`browser_bot.make`).
            append(
                &requests,
                Value::from_json(
                    &json!({ "id": null, "web": web_id, "op": "make", "arg": url }).to_string(),
                )
                .unwrap_or(Value::Nil),
            );
            Ok(Rc::new(NativePage {
                owner: owner.to_owned(),
                web_id,
                pages: pages.clone(),
                requests: requests.clone(),
                answers: answers.clone(),
            }) as Rc<dyn Page>)
        })
    };
    HOST.with(|host| {
        *host.borrow_mut() = Some(Host {
            registry: Rc::new(Registry::new(make_pages, Limits::default())),
            ui: Some(ui.clone()),
        });
    });
    // `browser.picture { node, max }`: the window's picture of a page's node,
    // as `{ png, width, height }`. (A function: it reads the last frame.)
    let picture_ui = ui.clone();
    host.function("browser.picture", move |arg| {
        let node = arg.field("node").and_then(number);
        let max = arg.field("max").and_then(number).unwrap_or(1280.);
        let Some(node) = node else {
            return Value::Nil;
        };
        let Some(ui) = picture_ui.upgrade() else {
            return Value::Nil;
        };
        let Some(node) = by_number(node.max(0.) as u32) else {
            return Value::Nil;
        };
        let Some(picture) = ui.snapshot(node, (max.max(1.) as u32).min(4096)) else {
            return Value::Nil;
        };
        let mut png = Vec::new();
        let encoded = {
            let mut encoder = png::Encoder::new(&mut png, picture.width(), picture.height());
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .and_then(|mut writer| writer.write_image_data(picture.pixels()))
                .is_ok()
        };
        if !encoded {
            return Value::Nil;
        }
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD.encode(&png);
        Value::from_json(
            &json!({ "png": png, "width": picture.width(), "height": picture.height() }).to_string(),
        )
        .unwrap_or(Value::Nil)
    });
    // `browser.call { owner, action, … }` → a reply: the app's own hand on
    // the registry the engine reaches (the bot pane's browser, a test).
    host.async_action("browser.call", |arg| {
        let owner = arg.field("owner").map(crate::auth::text).unwrap_or_default();
        let asked = call_from(&arg);
        async move {
            let Some(registry) = registry() else {
                return Err("this window has no browser".to_owned());
            };
            let reply = registry.call(&owner, asked).await.map_err(|err| err.to_string())?;
            Ok(value(&serde_json::to_value(reply).unwrap_or_default()))
        }
    });
    // `browser.changed { web }`: the page navigated, or its DOM moved on.
    host.action("browser.changed", |arg| {
        let web = arg.field("web").map(crate::auth::text).unwrap_or_default();
        page_changed(&web);
    });
    // `browser.shown { web, shown }`: the tab is showing (or was switched
    // away from).
    host.action("browser.shown", |arg| {
        let web = arg.field("web").map(crate::auth::text).unwrap_or_default();
        let shown = arg.field("shown").map(Value::truthy).unwrap_or(true);
        page_shown(&web, shown);
    });
    // `browser.takeover { web, on }`: the person has the page, or lets it go.
    host.action("browser.takeover", |arg| {
        let web = arg.field("web").map(crate::auth::text).unwrap_or_default();
        let on = arg.field("on").map(Value::truthy).unwrap_or(true);
        taken_over(&web, on);
    });
}

impl Host {
    /// The window's picture of `node`, as `{ png, width, height }`.
    fn picture(&mut self, node: zgx::scene::NodeId, max: u32) -> Option<String> {
        let ui = self.ui.as_ref()?.upgrade()?;
        let picture = ui.snapshot(node, max.max(1).min(4096))?;
        let mut png = Vec::new();
        let encoded = {
            let mut encoder = png::Encoder::new(&mut png, picture.width(), picture.height());
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .and_then(|mut writer| writer.write_image_data(picture.pixels()))
                .is_ok()
        };
        if !encoded {
            return None;
        }
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD.encode(&png);
        Some(
            json!({ "png": png, "width": picture.width(), "height": picture.height() })
                .to_string(),
        )
    }
}

/// A call as the scripts write it (`browser.call`'s argument).
pub fn call_from(arg: &Value) -> BrowserCall {
    let text = |key: &str| {
        arg.field(key)
            .map(crate::auth::text)
            .filter(|value| !value.is_empty())
    };
    let number = |key: &str| arg.field(key).and_then(number);
    BrowserCall {
        action: arg.field("action").map(crate::auth::text).unwrap_or_default(),
        tab: text("tab"),
        url: text("url"),
        title: text("title"),
        ref_id: text("ref"),
        text: text("text"),
        clear: arg.field("clear").map(Value::truthy),
        key: text("key"),
        direction: text("direction"),
        times: number("times").map(|n| n.max(0.) as u32),
        amount: number("amount").map(|n| n.max(0.) as u32),
        timeout_ms: number("timeoutMs").map(|n| n.max(0.) as u64),
        text_as: text("textAs"),
        max_side: number("maxSide").map(|n| n.max(0.) as u32),
    }
}

/// Whether a bot may open `url`: an `http(s)` address with a host and no
/// credentials in it (the panel's own rule, `browser_api.allowed`).
pub fn allowed(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty() && !authority.contains('@') && !authority.contains(char::is_whitespace)
}

fn short(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect()
}

fn next_page() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A number a script wrote.
/// The node a view registered (`view_mounted`), by the number it was handed.
fn by_number(number: u32) -> Option<zgx::scene::NodeId> {
    VIEWS.with(|views| views.borrow().values().copied().find(|node| node.number() == number))
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Num(n) => Some(*n),
        _ => None,
    }
}

fn value(json: &Json) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_opens_only_addresses_the_panel_would() {
        for url in ["https://example.com/", "http://localhost:3000/x", "https://a.test/?q=1"] {
            assert!(allowed(url), "{url}");
        }
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://user:pass@a.test/",
            "https://",
            "https:// a.test/",
            "a.test",
        ] {
            assert!(!allowed(url), "{url}");
        }
    }

    #[test]
    fn a_call_reads_the_scripts_words() {
        let call = call_from(&Value::record([
            ("action", Value::from("fill")),
            ("ref", Value::from("e3")),
            ("text", Value::from("cats")),
            ("clear", Value::from(false)),
            ("timeoutMs", Value::from(2500.0)),
        ]));
        assert_eq!(call.verb(), "fill");
        assert_eq!(call.reference(), Some("e3"));
        assert_eq!(call.text.as_deref(), Some("cats"));
        assert_eq!(call.clear, Some(false));
        assert_eq!(call.wait_ms(), 2500);
    }

    #[test]
    fn a_page_belongs_to_the_conversation_that_opened_it() {
        assert_eq!(short("3b0919d9-5edb-4ee9-a5e6-724e6ca70784"), "3b0919d9");
        assert_ne!(next_page(), next_page());
    }
}
