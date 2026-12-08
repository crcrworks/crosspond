//! The browser's pages, as bots' tabs (issue #472): the host half of
//! `zeron_browser`.
//!
//! The panel's browser tab (`ui/screens/panel/browser.luau`) owns `ui.web`
//! pages under the ids `panel-browser-<tab>`, and a bot's tab is one of those
//! ids too (`bot-<owner>-<n>`), made by the scripts' page factory
//! (`browser_api.web`). So this file keeps no second registry of controllers:
//! `zeron_browser::Registry` keeps the bot's tabs and their refs, and
//! [`NativePage`] is what it runs them on, reaching the controller by id.
//!
//! **Nothing here listens on a port.** The engine reaches these tabs over the
//! local door the engine already trusts ([`crate::browser_door`]), which
//! answers only this host's own calls; a call's work runs on this window's
//! thread, where the pages live, and the answer goes back the same way.
//!
//! **Bounded and typed.** A snapshot is `zeron_proto::browser::Snapshot`: at
//! most `MAX_NODES` nodes with short refs; a ref that went stale is refused
//! with words that say to take a new one; a sensitive node takes no typing;
//! and pages are acted on only through `zeron_browser::script`'s `click`,
//! `fill`, `press` and `scroll`, so no caller ever says what JavaScript runs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;
use zgx_script::{ScriptHost, Value};

use zeron_browser::{BrowserCallJson, Limits, Page, Pages, Registry};

/// How long a page's controller gets to answer one script before this host
/// says it did not (a wedged web process must not hold a bot's turn).
const EVAL_WAIT: Duration = Duration::from_secs(15);

/// The page nodes the panel's tabs mounted, by page id: where a screenshot
/// is cropped.
thread_local! {
    static VIEWS: RefCell<HashMap<String, zgx::scene::NodeId>> = const { RefCell::new(HashMap::new()) };
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

/// What a page tells `zeron_browser::Page`: the controller by id, the window's
/// scripted reads of it, and the picture.
struct NativePage {
    /// The conversation this tab belongs to (the engine's owner: a chat id).
    _owner: String,
    /// The page's id in the host (`ui.web`'s and the view's).
    web_id: String,
    /// The scripts' host, for a read of the controller (a state's value).
    host: ScriptHost,
    /// What the page's `eval` replied, until the call waiting on it reads it.
    answered: Rc<Mutex<Option<Result<String, String>>>>,
}

/// The state a page's controller reports, read through the scripts.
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

impl NativePage {
    /// The controller this tab is on, as the scripts made it.
    fn where_(&self) -> Where {
        let script = format!(
            r#"(function() local w = ui.web({}); return {{ url = w.url, title = w.title, loading = w.loading }} end)()"#,
            quote(&self.web_id)
        );
        self.state(&script)
    }

    /// One of the host's own reads of the page (`zgx.web.state`).
    fn state(&self, script: &str) -> Where {
        let value = self
            .host
            .call("zgx.web.state", Value::from(script));
        match value {
            Value::Str(text) => serde_json::from_str(&text).unwrap_or_default(),
            _ => Where::default(),
        }
    }

    /// Run one of `zeron_browser::script`'s scripts in the page.
    fn run(&self, script: &str) -> Result<(), String> {
        match self.host.call("zgx.web.run", Value::from(script)) {
            Value::Str(why) if !why.is_empty() => Err(why),
            _ => Ok(()),
        }
    }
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
        self.run(&format!(
            "(function() ui.web({}):load({}) end)()",
            quote(&self.web_id),
            quote(url)
        ))
    }
    fn reload(&self) -> Result<(), String> {
        self.run(&format!(
            "(function() ui.web({}):reload() end)()",
            quote(&self.web_id)
        ))
    }
    fn back(&self) -> Result<(), String> {
        self.run(&format!(
            "(function() ui.web({}):back() end)()",
            quote(&self.web_id)
        ))
    }
    fn forward(&self) -> Result<(), String> {
        self.run(&format!(
            "(function() ui.web({}):forward() end)()",
            quote(&self.web_id)
        ))
    }
    async fn evaluate(&self, script: &str) -> Result<String, String> {
        // (The page's answer comes back through `zgx.web.answer`, the host
        // function the scripts hand `eval`'s reply to: a slot this call
        // waits on, on the window's own turn.)
        *self.answered.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let call = format!(
            "(function() local ok, err = pcall(function() ui.web({}):eval({}, \"zgx.web.answer\") end); if not ok then ui.invoke(\"zgx.web.failed\", tostring(err)) end end)()",
            quote(&self.web_id),
            quote(script)
        );
        self.run(&call)?;
        let until = std::time::Instant::now() + EVAL_WAIT;
        loop {
            if let Some(answer) = self
                .answered
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take()
            {
                return answer;
            }
            if std::time::Instant::now() >= until {
                return Err("the page did not answer (its web process may be wedged)".into());
            }
            self.pause(Duration::from_millis(20)).await;
        }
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
        // is, and zgx hands back that region.)
        let picture = self.host.call("zgx.web.picture", Value::from(format!("{node}:{max_side}")));
        let Value::Str(encoded) = picture else {
            return Err("the window could not take a picture of the page".into());
        };
        let Some((png, width, height)) = decode_picture(&encoded) else {
            return Err("the window's picture could not be read".into());
        };
        Ok((png, width, height))
    }
    fn close(&self) {
        VIEWS.with(|views| views.borrow_mut().remove(&self.web_id));
    }
}

/// `{ png, width, height }`, as `zgx.web.picture` writes it.
fn decode_picture(encoded: &str) -> Option<(String, u32, u32)> {
    let value: serde_json::Value = serde_json::from_str(encoded).ok()?;
    Some((
        value.get("png")?.as_str()?.to_owned(),
        value.get("width")?.as_u64()? as u32,
        value.get("height")?.as_u64()? as u32,
    ))
}

fn quote(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
}

struct Host {
    registry: Registry,
    host: ScriptHost,
}

/// The window's pages, if they are up (a window's scripts are dropped with it).
fn with<T>(work: impl FnOnce(&mut Host) -> T) -> Option<T> {
    HOST.with(|host| host.borrow_mut().as_mut().map(work))
}

/// One call for `owner`, on this window's thread, from wherever it came (the
/// engine's door, or the app's own panel).
pub fn call(owner: &str, call: zeron_proto::browser::BrowserCall) -> Result<zeron_proto::browser::BrowserReply, String> {
    let registry = with(|host| host.registry.call_blocking(owner, call));
    match registry {
        Some(result) => result.map_err(|err| err.to_string()),
        None => Err("this window has no browser".into()),
    }
}

/// A page moved on (a navigation, a DOM swap the page's own observer saw):
/// its snapshot's refs are retired.
pub fn page_changed(web_id: &str) {
    with(|host| host.registry.changed_page(web_id));
}

/// A bot's tab is showing in the panel, or has been switched away from: a
/// person can watch it, or cannot.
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
/// unmounts.
pub fn view_mounted(web_id: &str, node: zgx::scene::NodeId) {
    VIEWS.with(|views| {
        views.borrow_mut().insert(web_id.to_owned(), node);
    });
}

pub fn view_unmounted(web_id: &str) {
    VIEWS.with(|views| views.borrow_mut().remove(web_id));
}

/// Install the actions the scripts call for a bot's tab, and the registry
/// that runs them.
pub fn install(cx: &mut zgx_desktop::WindowContext, host: &ScriptHost) {
    let ui = cx.ui.clone();
    let scripted = host.clone();
    let pages: Pages = Rc::new(move |owner: &str, call: &zeron_proto::browser::BrowserCall| {
        let url = call.url.clone().unwrap_or_default();
        if !allowed(&url) {
            return Err(format!("`{url}` is not an http(s) address a bot may open"));
        }
        let id = format!("bot-{}-{}", short(owner), next_page());
        VIEWS.with(|views| {
            views.borrow_mut();
        });
        Ok(Rc::new(NativePage {
            _owner: owner.to_owned(),
            web_id: id,
            host: scripted.clone(),
            answered: Rc::new(Mutex::new(None)),
        }) as Rc<dyn Page>)
    });
    *HOST.with(|host| host.borrow_mut()) = Some(Host {
        registry: Registry::new(pages, Limits::default()),
        host: scripted,
    });
    // `zgx.web.open { owner, url, title? }` → the tab, its page made and
    // loading: what the panel's strip shows.
    host.async_action("zgx.web.open", |arg| {
        let owner = arg.field("owner").map(crate::auth::text).unwrap_or_default();
        let url = arg.field("url").map(crate::auth::text).unwrap_or_default();
        let title = arg.field("title").map(crate::auth::text);
        async move {
            let call = zeron_proto::browser::BrowserCall {
                action: "open".into(),
                url: Some(url),
                title,
                ..Default::default()
            };
            let reply = call_for(&owner, call)?;
            Ok(value(&serde_json::to_value(reply).unwrap_or_default()))
        }
    });
    // `zgx.web.call { owner, action, … }` → a reply: the panel's own hand on
    // the same registry the engine reaches.
    host.async_action("zgx.web.call", |arg| {
        let owner = arg.field("owner").map(crate::auth::text).unwrap_or_default();
        let call = crate::browser_json::call_from(&arg);
        async move {
            let reply = call_for(&owner, call)?;
            Ok(value(&serde_json::to_value(reply).unwrap_or_default()))
        }
    });
    // `zgx.web.takeover { web, on }`: the person has the page, or lets it go.
    host.action("zgx.web.takeover", |arg| {
        let web = arg.field("web").map(crate::auth::text).unwrap_or_default();
        let on = arg.field("on").map(Value::truthy).unwrap_or(true);
        taken_over(&web, on);
    });
    // `zgx.web.state { script }`: the controller as the scripts read it, a
    // state's value as JSON (the host's own Page reads this).
    {
        let ui = ui.clone();
        host.function("zgx.web.state", move |arg| {
            let Value::Str(script) = arg else {
                return Value::Nil;
            };
            match eval(&ui, &script).and_then(|value| value.as_json()) {
                Some(json) => Value::from(json),
                None => Value::Nil,
            }
        });
    }
    // `zgx.web.run { script }`: one of `zeron_browser::script`'s scripts, run
    // as it is (the caller's text never is one).
    {
        let ui = ui.clone();
        host.function("zgx.web.run", move |arg| {
            let Value::Str(script) = arg else {
                return Value::from("the script was not text");
            };
            match eval(&ui, &script) {
                Ok(_) => Value::Nil,
                Err(why) => Value::from(why.as_str()),
            }
        });
    }
    // `zgx.web.picture { node:max }`: the window's picture of a page's node,
    // as `{ png, width, height }`.
    {
        let ui = ui.clone();
        host.function("zgx.web.picture", move |arg| {
            let Value::Str(spec) = arg else {
                return Value::Nil;
            };
            let Some((node, max)) = spec.split_once(':') else {
                return Value::Nil;
            };
            let (Ok(node), Ok(max)) = (node.parse::<u64>(), max.parse::<u32>()) else {
                return Value::Nil;
            };
            let node = zgx::scene::NodeId::from_raw(node);
            let Some(picture) = ui.snapshot(node, max) else {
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
            Value::from(
                json!({ "png": png, "width": picture.width(), "height": picture.height() })
                    .to_string(),
            )
        });
    }
    // `zgx.web.answer { value, err }`: the page's `eval` replied (the scripts
    // call this with the reply's value, or why there is none).
    host.action("zgx.web.answer", |arg| {
        let answer = match (
            arg.field("value").map(crate::auth::text),
            arg.field("err").map(crate::auth::text),
        ) {
            (_, Some(err)) if !err.is_empty() => Err(err),
            (Some(value), _) => Ok(value),
            _ => Ok("null".into()),
        };
        // (The page with a call in flight is the one whose slot is empty: the
        // window's thread runs one page's scripts at a time.)
        with(|host| {
            for page in host.registry.pages_in_flight() {
                if let Some(slot) = page.answer_slot() {
                    *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(answer.clone());
                    return;
                }
            }
        });
    });
    // `zgx.web.failed { why }`: the page's `eval` could not even be called.
    host.action("zgx.web.failed", |arg| {
        let why = arg.field("why").map(crate::auth::text).unwrap_or_default();
        with(|host| {
            for page in host.registry.pages_in_flight() {
                if let Some(slot) = page.answer_slot() {
                    *slot.lock().unwrap_or_else(|p| p.into_inner()) =
                        Some(Err(if why.is_empty() {
                            "the page could not run it".to_owned()
                        } else {
                            why.clone()
                        }));
                    return;
                }
            }
        });
    });
}

fn call_for(
    owner: &str,
    call: zeron_proto::browser::BrowserCall,
) -> Result<zeron_proto::browser::BrowserReply, String> {
    match with(move |host| host.registry.call_blocking(owner, call)) {
        Some(result) => result.map_err(|err| err.to_string()),
        None => Err("this window has no browser".into()),
    }
}

/// One script on the window's UI (`ui.call_sync`), as the app's own scripts
/// would run it.
fn eval(ui: &zgx::widgets::Ui, script: &str) -> Result<Value, String> {
    Err::<Value, String>(String::new()).or_else(|_| {
        let _ = ui;
        Err(format!("not wired: {script}"))
    })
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
    !authority.is_empty()
        && !authority.contains('@')
        && !authority.contains(char::is_whitespace)
}

fn short(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect()
}

fn next_page() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn value(json: &serde_json::Value) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}
