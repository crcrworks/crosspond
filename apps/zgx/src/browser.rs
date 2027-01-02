//! The browser's pages, as bots' tabs (issue #472): the host half of
//! `zeron_browser`.
//!
//! The panel's browser tab (`ui/screens/panel/browser.luau`) owns `ui.web`
//! pages under the ids `panel-browser-<tab>`, and a bot's tab is one of those
//! ids too (`bot-<owner>-<n>`), made by the scripts' page factory
//! (`screens/panel/browser_bot.luau`). So this file keeps no second registry of
//! controllers: `zeron_browser::Registry` keeps every tab (a chat's and the
//! person's own) and their refs, and [`NativePage`] is what it runs them on.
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
//! work runs on the app's thread, where the pages live, and the answer goes
//! back the same way.
//!
//! **The pages outlive the main window.** `screens/panel/browser_bot.luau`
//! declares a dedicated hidden host window (`browser-host`), which the app
//! opens (`crate::browser_host::host_window_options`) and mounts the pages no
//! panel claims into. A panel tab showing a bot's page still mounts the same
//! `ui.web` controller (the claim stack hands the view back and forth); the
//! hidden window keeps the script host, the pages, the registry and the door's
//! pump alive when the main window is hidden, minimized, on another chat or
//! closed.
//!
//! **Bounded and typed.** A snapshot is `zeron_proto::browser::Snapshot`: at
//! most `MAX_NODES` nodes with short refs; a ref that went stale is refused
//! with words that say to take a new one; a sensitive node takes no typing;
//! and pages are acted on only through `zeron_browser::script`'s `click`,
//! `fill`, `press` and `scroll`.

use std::cell::RefCell;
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
                    let value = answer.field("value").cloned().unwrap_or(Value::Nil);
                    return Ok(answer_text(&value));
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
    async fn handoff(&self, script: &str) -> Result<String, String> {
        // A dedicated host-only verb: the approved value never rides a
        // generic page call, and the page's answer is only whether it filled.
        let answer = self.request("handoff", Some(script)).await?;
        let ok = Value::from_json(&answer)
            .and_then(|value| value.field("ok").cloned())
            .is_some_and(|value| matches!(value, Value::Bool(true)));
        Ok(serde_json::json!({ "ok": ok }).to_string())
    }
    async fn pause(&self, d: Duration) {
        zgx::timer::sleep(d).await;
    }
    // A page is the platform's view: zgx's picture of the window is what it
    // drew under the page, not the page. The trait's refusal says so.
    fn id(&self) -> String {
        self.web_id.clone()
    }
    fn close(&self) {
        append(
            &self.requests,
            Value::from_json(&json!({ "id": null, "web": self.web_id, "op": "close" }).to_string()).unwrap_or(Value::Nil),
        );
    }
}


struct Host {
    registry: Rc<Registry>,
}

fn with<T>(work: impl FnOnce(&mut Host) -> T) -> Option<T> {
    HOST.with(|host| host.borrow_mut().as_mut().map(work))
}

/// The window's registry, while it has one (a window's scripts go with it).
pub fn registry() -> Option<Rc<Registry>> {
    with(|host| host.registry.clone())
}

/// A page moved on (a navigation, a DOM swap the page's own observer saw):
/// its snapshot's refs are retired, and its address is where it went.
pub fn page_changed(web_id: &str, url: &str) {
    with(|host| {
        if url.trim().is_empty() {
            host.registry.changed_page(web_id);
        } else {
            host.registry.page_navigated(web_id, url);
        }
    });
}

/// A bot's tab is showing in the panel, or has been switched away from.
pub fn page_shown(web_id: &str, shown: bool) {
    with(|host| host.registry.page_shown(web_id, shown));
}

/// The main window closed: its panel no longer shows any page, so the tiles'
/// `visible` metadata goes back to the hidden host window's mount. (The
/// scripts' claim stack is bypassed through [`PANEL_OPEN`], which is what
/// makes the host window mount every page even if a panel's cleanup never
/// ran while the window went away.)
pub fn panel_closed() {
    with(|host| {
        let ids: Vec<String> = host.registry.all().into_iter().map(|tab| tab.id).collect();
        for id in ids {
            host.registry.set_visible(&id, false);
        }
    });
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

/// The shared keys the host and `screens/panel/browser_bot.luau` speak on.
pub const PAGES: &str = "browser.pages";
pub const REQUESTS: &str = "browser.requests";
pub const ANSWERS: &str = "browser.answers";
/// Whether the main window's panel can hold a page's view (`false` once the
/// main window closes): the hidden host window then mounts every bot page.
pub const PANEL_OPEN: &str = "browser.panel_open";

/// Install the browser: the registry, and the one host function a picture
/// needs (the rest of the work is the scripts', through the shared keys).
pub fn install(_cx: &mut zgx_desktop::WindowContext, host: &ScriptHost) {
    // (The scripts' shapes: a map for the pages and the answers, a list for
    // the requests. The first script to ask makes the value, so both ends
    // start from the same one.)
    let pages = host.shared(PAGES, Value::Map(Rc::from([]))).signal();
    let requests = host.shared(REQUESTS, Value::List(Rc::from([]))).signal();
    let answers = host.shared(ANSWERS, Value::Map(Rc::from([]))).signal();
    let _panel_open = host.shared(PANEL_OPEN, Value::Bool(true));
    // (The scripts' answers are read by id and removed as they are taken:
    // the signal is theirs to write, this side reads it.)
    // (The follow action shares the same signals; keep them before the page
    // factory takes its own clones.)
    let follow_pages = (pages.clone(), requests.clone(), answers.clone());
    let make_pages: Pages = {
        Rc::new(move |owner: &str, call: &BrowserCall| {
            let url = call.url.clone().unwrap_or_default();
            if !allowed(&url) {
                return Err(format!("`{url}` is not an http(s) address a bot may open"));
            }
            let web_id = format!("bot-{}-{}", short(owner), next_page());
            // The page itself is the scripts' to make (they own `ui.web`):
            // this is the id the host and the panel agree on, and the
            // request list hands it over (`browser_bot.make`), the owner
            // with it: the panel opens the tab in that chat's panel, so the
            // page shows for the person in that chat.
            append(
                &requests,
                Value::from_json(&make_request(owner, &web_id, &url).to_string())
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
        });
    });
    // `BrowserTabs {}` → every bot browser tab this window holds, for the
    // person's viewer (issue #535): the engine's own read, which resolves
    // each tab's owner to a task/thread. Without this bridge the panel's
    // `ui.call("BrowserTabs")` had no handler at all (issue #541), so its
    // list failed before it could even say it was empty.
    install_tabs(host, || async { crate::engine::get().call("BrowserTabs", json!({})).await });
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
    // `browser.follow { web }` → a page the panel made and followed (a tab the
    // person opened, `panel-browser-<tab>`): the registry tracks it too, so a
    // chat's `browser` can list and act on it like a bot's own tab (issue
    // #1040). A bot's `bot-<owner>-<n>` page is already in the registry from
    // its `open`; following it again is a no-op.
    host.action("browser.follow", move |arg| {
        let web = arg.field("web").map(crate::auth::text).unwrap_or_default();
        if web.is_empty() {
            return;
        }
        let (pages, requests, answers) = &follow_pages;
        with(|host| {
            let page = Rc::new(NativePage {
                owner: zeron_browser::PERSON.to_owned(),
                web_id: web.clone(),
                pages: (*pages).clone(),
                requests: (*requests).clone(),
                answers: (*answers).clone(),
            }) as Rc<dyn Page>;
            host.registry.follow_page(zeron_browser::PERSON, page);
        });
    });
    // `browser.unfollow { web }`: the person closed that tab in the app, so
    // the registry forgets it (its page is already closing or closed).
    host.action("browser.unfollow", |arg| {
        let web = arg.field("web").map(crate::auth::text).unwrap_or_default();
        if web.is_empty() {
            return;
        }
        with(|host| {
            host.registry.forget_page(&web);
        });
    });
    // `browser.changed { web, url }`: the page navigated (with the address
    // the navigation named), or its DOM moved on.
    host.action("browser.changed", |arg| {
        let web = arg.field("web").map(crate::auth::text).unwrap_or_default();
        let url = arg.field("url").map(crate::auth::text).unwrap_or_default();
        page_changed(&web, &url);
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

/// Register the viewer's whole-tab list (`BrowserTabs`) on its own, so a
/// test can answer it without an engine: `call` is the engine's read.
fn install_tabs<F, Fut>(host: &ScriptHost, call: F)
where
    F: Fn() -> Fut + Clone + 'static,
    Fut: std::future::Future<Output = Result<Json, String>> + 'static,
{
    host.async_action("BrowserTabs", move |_arg| {
        let call = call.clone();
        async move {
            let rows = call().await?;
            Ok(value(&rows))
        }
    });
}

/// The scripts' request for a bot's page (`browser_bot.luau`'s `make`): the
/// id the host and the panel agree on, the address, and the chat it is the
/// chat's — which the panel opens the tab in. Without the owner the scripts
/// fell back to the page's id, and the tab opened under a session that never
/// shows (issue #492).
fn make_request(owner: &str, web_id: &str, url: &str) -> Json {
    json!({ "id": null, "web": web_id, "op": "make", "arg": url, "owner": owner })
}

/// What an answer from `browser.answers` carries. A page's `eval` answers
/// with JSON *text* (`browser_bot.luau` writes the value the page gave as a
/// string), so a string is handed on as it is: encoding it again as a JSON
/// string made `parse_snapshot` read a string where it wanted a
/// `RawSnapshot` (issue #526). Anything else is carried as JSON.
fn answer_text(value: &Value) -> String {
    match value {
        Value::Nil => "null".into(),
        Value::Str(text) => text.to_string(),
        Value::Text(text) => text.to_string(),
        other => other.to_json(),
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
        service: text("service"),
        field_kind: text("fieldKind"),
        connection_id: text("connectionId"),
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
        scope: text("scope"),
        role: text("role"),
        name_contains: text("nameContains"),
        include_snapshot: arg.field("includeSnapshot").map(Value::truthy),
        goal: text("goal"),
        max_steps: number("maxSteps").map(|n| n.max(0.) as u32),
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
    fn the_viewer_reads_the_tabs_through_the_hosts_browser_tabs_action() {
        // (Issue #541: the panel called `ui.call("BrowserTabs")`, but the
        // app registered no handler, so the promise threw and the list never
        // got as far as saying it was empty.)
        use zgx_script::testing::TestApp;
        let mut app = TestApp::new(|runtime| {
            let host = ScriptHost::inline(
                runtime,
                "app",
                r#"
                    local seen = ui.state("seen", "")
                    ui.call("BrowserTabs", {}):after(function(rows)
                        seen:set(rows[1].web)
                    end, function(why)
                        seen:set(why)
                    end)
                    return ui.text { function() return seen:get() end }
                "#,
            );
            install_tabs(&host, || async {
                Ok(json!([
                    { "id": "tab-1", "web": "bot-chata-1", "owner": "chat-a", "title": "A", "url": "https://a.test/" }
                ]))
            });
            host
        });
        assert!(
            app.wait_until(|app| app.tree().contains("bot-chata-1")),
            "the list never arrived: {}",
            app.tree()
        );
        assert!(app.error().is_none(), "{:?}", app.error());
    }

    #[test]
    fn a_ui_calls_promise_is_userdata_so_the_list_is_never_judged_by_its_shape() {
        // (Issue #547: the panel guarded `ui.call`'s answer with
        // `type(promise) == "table"` before attaching handlers. A real call's
        // promise is `PromiseUd`, a userdata — so a working host action was
        // read as a missing handler, and the list showed its error state
        // over an engine that had answered. This pins what `ui.call` hands
        // a script: the call is guarded (it throws when no handler is
        // registered), never the promise's shape.)
        use zgx_script::testing::TestApp;
        let mut app = TestApp::new(|runtime| {
            let host = ScriptHost::inline(
                runtime,
                "app",
                r#"
                    local kind = ui.state("kind", "")
                    local seen = ui.state("seen", "")
                    local function ask()
                        local ok, pending = pcall(function() return ui.call("BrowserTabs", {}) end)
                        if not ok or pending == nil then
                            seen:set("no handler")
                            return
                        end
                        kind:set(type(pending))
                        local attached = pcall(function()
                            pending:after(function(rows)
                                seen:set(rows[1].web)
                            end, function(why)
                                seen:set(why)
                            end)
                        end)
                        if not attached then
                            seen:set("no promise")
                        end
                    end
                    ui.after(0, ask)
                    return ui.text { function() return kind:get() .. ":" .. seen:get() end }
                "#,
            );
            install_tabs(&host, || async {
                Ok(json!([
                    { "id": "tab-1", "web": "bot-chata-1", "owner": "chat-a", "title": "A", "url": "https://a.test/" }
                ]))
            });
            host
        });
        assert!(
            app.wait_until(|app| app.tree().contains("userdata:bot-chata-1")),
            "the promise was not a userdata the list could use: {}",
            app.tree()
        );
        assert!(app.error().is_none(), "{:?}", app.error());
    }

    #[test]
    fn a_page_snapshot_that_arrives_as_text_is_read_as_json() {
        // (`browser_bot.luau`'s `eval` answers with the page's JSON text, so
        // `browser.answers` holds a string. Reading that string as JSON —
        // `to_json` — quoted and escaped it, and the snapshot parser was
        // handed a string where it wanted a `RawSnapshot`; issue #526.)
        // Two answers in a row, as two `snapshot` calls make: the second
        // snapshot's page generation moved on.
        for generation in [3u64, 4] {
            let page = format!(
                r#"{{"nodes":[{{"ref":"e1","role":"link","name":"Learn more"}}],"truncated":false,"url":"https://example.com/","title":"Example Domain","generation":{generation}}}"#
            );
            let answer =
                Value::record([("ok", Value::from(true)), ("value", Value::from(page.as_str()))]);
            let text = answer_text(&answer.field("value").expect("the page's answer"));
            let snapshot = zeron_browser::parse_snapshot("bot-chata-1", &text)
                .expect("the page's snapshot reads");
            assert_eq!(text, page);
            assert_eq!(snapshot.page_generation, generation);
            assert_eq!(snapshot.title.as_deref(), Some("Example Domain"));
            assert_eq!(snapshot.nodes.len(), 1);
            assert_eq!(snapshot.nodes[0].reference, "e1");
        }
    }

    #[test]
    fn a_page_snapshot_that_did_not_answer_is_still_null() {
        assert_eq!(answer_text(&Value::Nil), "null");
    }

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
            ("scope", Value::from("main")),
            ("role", Value::from("button")),
            ("nameContains", Value::from("Save")),
            ("includeSnapshot", Value::from(true)),
        ]));
        assert_eq!(call.verb(), "fill");
        assert_eq!(call.reference(), Some("e3"));
        assert_eq!(call.text.as_deref(), Some("cats"));
        assert_eq!(call.clear, Some(false));
        assert_eq!(call.wait_ms(), 2500);
        assert_eq!(call.scope.as_deref(), Some("main"));
        assert_eq!(call.role.as_deref(), Some("button"));
        assert_eq!(call.name_contains.as_deref(), Some("Save"));
        assert_eq!(call.include_snapshot, Some(true));
    }

    #[test]
    fn a_page_is_made_for_the_chat_that_asked_for_it() {
        // (The panel opens a bot's tab in the chat's panel: given the page's
        // id as its owner, it opened one under a session that never shows,
        // and the page was never mounted — the first snapshot then waited
        // for an answer that could not come.)
        let request = make_request("chat-a", "bot-chata-1", "https://a.test/");
        assert_eq!(request["op"], "make");
        assert_eq!(request["owner"], "chat-a");
        assert_eq!(request["web"], "bot-chata-1");
    }

    #[test]
    fn a_page_belongs_to_the_conversation_that_opened_it() {
        assert_eq!(short("3b0919d9-5edb-4ee9-a5e6-724e6ca70784"), "3b0919d9");
        assert_ne!(next_page(), next_page());
    }
}
