//! A bot's own Dashboard script (issue #425, Phase 2): the `dashboard.luau` a
//! bot keeps in its home, read from the engine and run in the app's visual
//! sandbox (`crates/visual`, exactly as `src/visuals.rs` runs a visual).
//!
//! Two halves, both the app's:
//!
//! - **the read**: `dashboards.load { bot, device? }` asks the engine
//!   (`GetBotDashboard`, from `device` when the bot's home is elsewhere) and
//!   starts what comes back as a **page** — a visual given the bot's data as
//!   its `data` global (`Visual::load_page`). A bot with no file is
//!   `state: "missing"` and a file that does not load is `state: "broken"`
//!   with its reason; both mean the default Dashboard draws, and a broken one
//!   is explained rather than silently ignored.
//! - **the seam**: a page's `ui.open { what, id? }` records an ask, never an
//!   action. `dashboards.ask bot` hands them to the scripts, and the only
//!   things the Dashboard's script honours are navigations (`chat`, `task`,
//!   `settings`, `home`) and one deliberate new chat. There is no path from a
//!   page to a turn, a thread, a store or a file: it draws and it asks.
//!
//! The script is not a plugin and not an agent's: it is the bot's own file,
//! shown only inside that bot's Dashboard, in the sandbox a reply's visual
//! runs in. Nothing here writes a file or a row.
//!
//! Hot reload is the engine's stamp: a page holds the script it was given at
//! one stamp, and a newer stamp (the file rewritten) starts it again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

/// Where one bot's script stands.
#[derive(Clone, Debug, PartialEq)]
enum Load {
    /// Asked for, not answered yet.
    Loading,
    /// The engine says there is no file: the default Dashboard draws.
    Missing,
    /// The script is here and could not be read or run: the reason is shown,
    /// and the default Dashboard draws under it.
    Broken(String),
    /// Running in the sandbox (`visuals`' page `page:<bot>`).
    Ready,
}

/// One bot's page.
struct Entry {
    load: Load,
    /// The bot's data the page was last given (the watch restarts a page with
    /// it, so a rewrite does not blank what the script reads).
    data: Json,
    /// The checksum the script was read at: a different one starts it again.
    stamp: String,
    source: String,
    rev: u64,
}

impl Entry {
    fn at(load: Load) -> Self {
        Self {
            load,
            data: Json::Null,
            stamp: String::new(),
            source: String::new(),
            rev: 0,
        }
    }

    fn snapshot(&self, bot: &str) -> Value {
        // (The tree, handlers and canvas drawings are the sandbox's: a page is
        // `visuals`' visual, so its own snapshot gives them and a page can have
        // canvases without a second renderer. A page whose script threw after
        // drawing has a tree and an error — the last good view, with what went
        // wrong beside it — so it stays `ready` and carries the error; one that
        // never rendered, or did not load, is `broken` and falls back.)
        match &self.load {
            Load::Ready => {
                let page = crate::visuals::snapshot(&crate::visuals::page_id(bot));
                let page_state = page.field("state").map(crate::auth::text).unwrap_or_default();
                let page_error = page.field("error").map(crate::auth::text).unwrap_or_default();
                if page_state == "failed" {
                    return merge(
                        page,
                        bot,
                        "broken",
                        &self.stamp,
                        Some(page_error.as_str()),
                    );
                }
                if page_state != "ready" {
                    return merge(page, bot, "loading", &self.stamp, None);
                }
                if page_error.is_empty() {
                    return merge(page, bot, "ready", &self.stamp, None);
                }
                // (A tree and an error: the script threw in a handler, so the
                // view it last drew stays and the message goes beside it —
                // the error is carried, not swallowed.)
                merge(page, bot, "ready", &self.stamp, Some(page_error.as_str()))
            }
            Load::Missing => self.simple(bot, "missing", None),
            Load::Broken(why) => self.simple(bot, "broken", Some(why.as_str())),
            Load::Loading => self.simple(bot, "loading", None),
        }
    }

    fn simple(&self, bot: &str, state: &str, error: Option<&str>) -> Value {
        let mut fields = vec![
            ("bot", Value::from(bot)),
            ("state", Value::from(state)),
            ("stamp", Value::from(self.stamp.as_str())),
        ];
        if let Some(error) = error {
            fields.push(("error", Value::from(error)));
        }
        Value::record(fields)
    }
}

/// A page's snapshot with the Dashboard's own fields (state and stamp) in it.
fn merge(page: Value, bot: &str, state: &str, stamp: &str, error: Option<&str>) -> Value {
    let Value::Map(fields) = &page else {
        return page;
    };
    let mut owned: Vec<(std::rc::Rc<str>, Value)> = fields
        .iter()
        .filter(|(key, _)| !matches!(&**key, "title" | "state"))
        .cloned()
        .collect();
    owned.push((std::rc::Rc::from("bot"), Value::from(bot)));
    owned.push((std::rc::Rc::from("state"), Value::from(state)));
    owned.push((std::rc::Rc::from("stamp"), Value::from(stamp)));
    if let Some(error) = error {
        owned.push((std::rc::Rc::from("error"), Value::from(error)));
    }
    Value::Map(owned.into())
}

/// Every bot's Dashboard this app shows.
#[derive(Default)]
struct Dashboards {
    entries: RefCell<HashMap<String, Entry>>,
    shared: RefCell<Vec<Shared>>,
    /// The engine watch keeping one bot's page current, one per bot shown.
    watching: RefCell<HashMap<String, crate::engine::rpc::Watch>>,
}

thread_local! {
    static DASHBOARDS: Rc<Dashboards> = Rc::default();
}

impl Dashboards {
    /// The bot's tables moved: the page already on screen runs once more with
    /// the newer data, and no engine read happens. A page that is not mine to
    /// start (missing, broken, loading) keeps what it has.
    fn apply_data(&self, bot: &str, data: Json) {
        let changed = self
            .with(bot, |e| {
                // (The same tables are not a change: a mount's first data
                // effect would otherwise restart a page the read just drew.)
                if e.data == data {
                    return false;
                }
                e.data = data.clone();
                e.load == Load::Ready
            })
            .unwrap_or(false);
        if changed {
            crate::visuals::set_page_data(bot, data);
            self.with(bot, |e| e.rev += 1);
            self.publish();
        }
    }

    /// The stamps the scripts read: a changed one says "read it again".
    fn revs(&self) -> Value {
        let entries = self.entries.borrow();
        Value::record(entries.iter().map(|(bot, e)| {
            (
                bot.as_str(),
                Value::record([
                    ("stamp", Value::from(e.stamp.as_str())),
                    ("rev", Value::Num(e.rev as f64)),
                ]),
            )
        }))
    }

    fn publish(&self) {
        let value = self.revs();
        for shared in self.shared.borrow().iter() {
            shared.set(value.clone());
        }
    }

    fn with<R>(&self, bot: &str, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
        let mut entries = self.entries.borrow_mut();
        entries.get_mut(bot).map(f)
    }

    /// Note that `bot`'s script is being read: a bot not seen before shows
    /// `loading` until the engine answers, and one already here keeps what it
    /// draws (a re-read does not blank a page the person is reading).
    fn asked(&self, bot: &str) {
        self.entries
            .borrow_mut()
            .entry(bot.to_string())
            .or_insert_with(|| Entry::at(Load::Loading));
    }

    /// Forget one bot's page (it was released: read again when shown again).
    fn forget(&self, bot: &str) {
        if let Some(mut entry) = self.entries.borrow_mut().remove(bot) {
            entry.load = Load::Loading;
        }
    }
}

/// The calls and the shared record, on `host` (a test's too).
pub fn register(host: &ScriptHost) {
    let boards = DASHBOARDS.with(Rc::clone);
    boards.shared.borrow_mut().push(host.shared("dashboards", boards.revs()));

    // `dashboards.load { bot, device?, data? }`: ask the engine (from `device`
    // when the bot's home is there), then run what comes back.
    let b = boards.clone();
    host.async_action("dashboards.load", move |arg| {
        let b = b.clone();
        async move { load(b, arg).await }
    });
    // `dashboards.data { bot, data }`: the bot's tables moved (a chat opened, a
    // task done) — the page already on screen runs once more with them, and
    // the engine is asked nothing (a second `GetBotDashboard` is what once
    // asked the wrong device and wiped a remote bot's page).
    let b = boards.clone();
    host.action("dashboards.data", move |arg| {
        let bot = arg.field("bot").map(crate::auth::text).unwrap_or_default();
        if bot.is_empty() {
            return;
        }
        let data = arg
            .field("data")
            .and_then(|value| serde_json::from_str::<Json>(&value.to_json()).ok())
            .unwrap_or(Json::Null);
        b.apply_data(&bot, data);
    });
    // `dashboards.get bot`: what the scripts draw.
    let b = boards.clone();
    host.function("dashboards.get", move |arg| {
        let bot = arg.field("bot").map(crate::auth::text).unwrap_or_default();
        b.with(&bot, |e| e.snapshot(&bot)).unwrap_or(Value::Nil)
    });
    // `dashboards.event { bot, h, arg? }`: a control's handler, then the view
    // rendered again (the visual's own event path: a page *is* a visual).
    let b = boards.clone();
    host.action("dashboards.event", move |arg| {
        let bot = arg.field("bot").map(crate::auth::text).unwrap_or_default();
        let id = crate::visuals::page_id(&bot);
        let handler = arg.field("h").and_then(Value::as_f64).unwrap_or(-1.);
        if handler < 0. {
            return;
        }
        crate::visuals::event(&id, handler as u32, arg.field("arg"));
        // (The Dashboard drawing the page hears the handler, whatever the tree
        // it drew before and after: it reads what the page asked for.)
        b.with(&bot, |e| e.rev += 1);
        b.publish();
    });
    // `dashboards.ask bot`: what the page has asked for since last read, each
    // `{ what, id? }` — the Dashboard decides what it honours.
    host.function("dashboards.ask", move |arg| {
        let bot = arg.field("bot").map(crate::auth::text).unwrap_or_default();
        let asks = crate::visuals::page_asks(&bot);
        Value::List(
            asks.into_iter()
                .map(|ask| {
                    let mut fields = vec![("what", Value::from(ask.what.as_str()))];
                    if let Some(id) = ask.id {
                        fields.push(("id", Value::from(id.as_str())));
                    }
                    Value::record(fields)
                })
                .collect::<Vec<_>>()
                .into(),
        )
    });
    // `dashboards.draw bot { h, w, ht, t, px, py, down }`: a page's canvas,
    // through the visual's own drawing.
    host.function("dashboards.draw", move |arg| {
        let bot = arg.field("bot").map(crate::auth::text).unwrap_or_default();
        crate::visuals::draw(&crate::visuals::page_id(&bot), arg)
    });
    // `dashboards.release bot`: the page is gone from the screen; its VM may go.
    let b = boards.clone();
    host.action("dashboards.release", move |arg| {
        let bot = arg.field("bot").map(crate::auth::text).unwrap_or_default();
        b.watching.borrow_mut().remove(&bot);
        crate::visuals::release_page(&bot);
        b.forget(&bot);
    });
}

/// The hot reload: once a bot's page is read, the engine's
/// `WatchBotDashboard` for that bot keeps it current — a rewritten
/// `dashboard.luau` arrives as a frame at a new stamp, and the page starts
/// again from it. One watch per bot shown, dropped when its page is released.
fn watch_bot(bot: &str, boards: &Rc<Dashboards>) {
    let Some(rpc) = crate::engine::get().current() else {
        // (No connection yet: the read itself had none either, so there is
        // nothing to keep current.)
        return;
    };
    let id = bot.to_string();
    let heard = Rc::downgrade(boards);
    let watching = rpc.watch("WatchBotDashboard", json!({ "botId": bot }), move |frame| {
        let Some(boards) = heard.upgrade() else { return };
        let answer = frame["dashboard"].clone();
        if answer.is_null() {
            return;
        }
        let state = answer["state"].as_str().unwrap_or("missing").to_string();
        let stamp = answer["stamp"].as_str().unwrap_or_default().to_string();
        let known = boards
            .entries
            .borrow()
            .get(&id)
            .map(|entry| entry.stamp.clone());
        // (The first frame is the read the caller already has; every later
        // one is a change.)
        if known.as_deref() == Some(stamp.as_str()) {
            return;
        }
        let source = answer["source"].as_str().unwrap_or_default().to_string();
        let data = boards
            .entries
            .borrow()
            .get(&id)
            .map(|entry| entry.data.clone())
            .unwrap_or(Json::Null);
        let mut entries = boards.entries.borrow_mut();
        let Some(entry) = entries.get_mut(&id) else { return };
        match state.as_str() {
            "ready" => {
                entry.stamp = stamp;
                entry.source = source.clone();
                entry.load = Load::Ready;
                entry.rev += 1;
                drop(entries);
                crate::visuals::open_page(&id, &source, data);
            }
            "broken" => {
                entry.stamp = stamp;
                entry.load = Load::Broken(
                    answer["error"]
                        .as_str()
                        .unwrap_or("this script could not be read")
                        .to_string(),
                );
                entry.rev += 1;
            }
            _ => {
                entry.stamp = stamp;
                entry.load = Load::Missing;
                entry.rev += 1;
            }
        }
        boards.publish();
    });
    boards.watching.borrow_mut().insert(bot.to_string(), watching);
}

/// `dashboards.load`: the engine's answer, then the page.
async fn load(boards: Rc<Dashboards>, arg: Value) -> Result<Value, String> {
    let bot = arg.field("bot").map(crate::auth::text).unwrap_or_default();
    if bot.is_empty() {
        return Err("no bot".into());
    }
    // (`data`: the Dashboard's own read-only tables for the page, built by the
    // scripts from the engine's rows and handed here as JSON.)
    let data = arg
        .field("data")
        .and_then(|value| serde_json::from_str::<Json>(&value.to_json()).ok())
        .unwrap_or(Json::Null);
    boards.asked(&bot);
    boards.publish();
    let mut params = json!({ "botId": bot });
    let device = arg
        .field("device")
        .map(crate::auth::text)
        .filter(|d| !d.is_empty());
    if let Some(device) = device {
        params["targetDeviceId"] = Json::from(device);
    }
    let answer = match crate::engine::get().call("GetBotDashboard", params).await {
        Ok(answer) => answer["dashboard"].clone(),
        Err(why) => {
            boards.with(&bot, |e| {
                e.load = Load::Broken(format!("the bot's Dashboard could not be read: {why}"));
                e.rev += 1;
            });
            boards.publish();
            return Ok(Value::Nil);
        }
    };
    boards.answer(&bot, answer, data);
    if boards
        .entries
        .borrow()
        .get(&bot)
        .is_some_and(|entry| entry.load != Load::Loading)
    {
        watch_bot(&bot, &boards);
    }
    boards.publish();
    Ok(Value::Nil)
}

impl Dashboards {
    /// The engine's answer, applied: ready runs, missing and broken say so.
    fn answer(&self, bot: &str, answer: Json, data: Json) {
        // (Kept for the hot reload: a page restarted by a rewritten script is
        // given the data it last had.)
        let state = answer["state"].as_str().unwrap_or("missing");
        let stamp = answer["stamp"].as_str().unwrap_or_default().to_string();
        let mut entries = self.entries.borrow_mut();
        let entry = entries
            .entry(bot.to_string())
            .or_insert_with(|| Entry::at(Load::Loading));
        let same = entry.stamp == stamp && entry.load == Load::Ready;
        let data_moved = same && entry.data != data;

        entry.stamp = stamp;
        entry.data = data.clone();
        match state {
            // (The same script, newer tables: the page on screen is given them
            // and keeps its state — a re-read at one stamp is never a restart.)
            "ready" if same => {
                if data_moved {
                    entry.rev += 1;
                    drop(entries);
                    crate::visuals::set_page_data(bot, data);
                }
            }
            "ready" => {
                let source = answer["source"].as_str().unwrap_or_default().to_string();
                entry.source = source.clone();
                entry.load = Load::Ready;
                entry.rev += 1;
                drop(entries);
                crate::visuals::open_page(bot, &source, data);
            }
            "broken" => {
                entry.load = Load::Broken(
                    answer["error"]
                        .as_str()
                        .unwrap_or("this script could not be read")
                        .to_string(),
                );
                entry.rev += 1;
            }
            _ => {
                entry.load = Load::Missing;
                entry.rev += 1;
            }
        }
    }
}

/// Install on the app's window: the scripts' calls (no window of its own).
pub fn install(_cx: &mut WindowContext, host: &ScriptHost) {
    register(host);
}

/// (For tests: a page started from `source`, as a load would start it.)
#[cfg(test)]
pub fn preload(bot: &str, source: &str, data: Json) {
    let boards = DASHBOARDS.with(Rc::clone);
    {
        let mut entries = boards.entries.borrow_mut();
        let mut entry = Entry::at(Load::Ready);
        entry.stamp = "test".into();
        entry.source = source.into();
        // (As a real read records it: the page was started from these tables,
        // so the component's first data pass is not a change.)
        entry.data = data.clone();
        entry.rev += 1;
        entries.insert(bot.to_string(), entry);
    }
    crate::visuals::open_page(bot, source, data);
    boards.publish();
}

/// (For tests: `dashboards.get bot` as the scripts get it.)
#[cfg(test)]
pub fn snapshot(bot: &str) -> Value {
    DASHBOARDS.with(|b| b.with(bot, |e| e.snapshot(bot)).unwrap_or(Value::Nil))
}

/// (For tests: `dashboards.ask bot`'s asks.)
#[cfg(test)]
pub fn asks(bot: &str) -> Vec<zeron_visual::Ask> {
    crate::visuals::page_asks(bot)
}

/// (For tests: a page that did not load, as `dashboards.load` reports a
/// `broken` answer.)
#[cfg(test)]
pub fn preload_broken(bot: &str, error: &str) {
    let boards = DASHBOARDS.with(Rc::clone);
    {
        let mut entries = boards.entries.borrow_mut();
        let mut entry = Entry::at(Load::Broken(error.to_string()));
        entry.stamp = "test".into();
        entry.rev += 1;
        entries.insert(bot.to_string(), entry);
    }
    boards.publish();
}

/// (For tests: a bot with no script, as `dashboards.load` reports `missing`.)
#[cfg(test)]
pub fn preload_missing(bot: &str) {
    let boards = DASHBOARDS.with(Rc::clone);
    {
        let mut entries = boards.entries.borrow_mut();
        let mut entry = Entry::at(Load::Missing);
        entry.stamp = "test".into();
        entry.rev += 1;
        entries.insert(bot.to_string(), entry);
    }
    boards.publish();
}

/// (For tests: the state a bot's page is in, as the entry holds it.)
#[cfg(test)]
impl Dashboards {
    fn stamp_of(&self, bot: &str) -> String {
        self.entries
            .borrow()
            .get(bot)
            .map(|e| e.stamp.clone())
            .unwrap_or_default()
    }

    fn load_of(&self, bot: &str) -> &'static str {
        match self.entries.borrow().get(bot).map(|e| &e.load) {
            Some(Load::Ready) => "ready",
            Some(Load::Missing) => "missing",
            Some(Load::Broken(_)) => "broken",
            _ => "loading",
        }
    }


}

/// (For tests: the state a bot's page is in.)
#[cfg(test)]
pub fn load_state(bot: &str) -> String {
    let value = snapshot(bot);
    value.field("state").map(crate::auth::text).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_visual as zv;

    fn ready_answer(source: &str, stamp: &str) -> Json {
        json!({ "state": "ready", "stamp": stamp, "source": source })
    }

    /// The module's registry (the tests each own their bot id: the page cache
    /// is per thread and outlives a test).
    fn boards() -> Rc<Dashboards> {
        DASHBOARDS.with(Rc::clone)
    }

    #[test]
    fn a_page_is_started_with_the_data_its_first_read_carried() {
        // (The reviewer's probe: a page reading `data.chats` must not throw,
        // because the read that starts it is the one with the tables.)
        let source = r#"
            return function()
              return ui.column { gap = 8,
                ui.text { data.bot.name .. ":" .. tostring(#data.chats) },
              }
            end
        "#;
        let bot = "rev-data";
        let boards = boards();
        let data = json!({ "bot": { "name": "Umi" }, "chats": [ {}, {} ] });
        boards.answer(bot, ready_answer(source, "s1"), data);
        assert_eq!(boards.load_of(bot), "ready");
        let snapshot = crate::visuals::snapshot(&crate::visuals::page_id(bot));
        assert_eq!(
            snapshot.field("state").map(crate::auth::text).as_deref(),
            Some("ready"),
            "the page drew, rather than throwing on missing data: {:?}",
            snapshot.field("error").map(crate::auth::text)
        );
        let tree = snapshot.field("tree").expect("a tree").clone();
        assert!(zdt(&tree).contains("Umi:2"), "{}", zdt(&tree));
        crate::visuals::release_page(bot);
    }

    /// Every text a tree's nodes carry, joined (the page's words).
    fn zdt(value: &Value) -> String {
        fn walk(value: &Value, out: &mut Vec<String>) {
            if let Value::Map(fields) = value {
                let mut texts = Vec::new();
                for (key, field) in fields.iter() {
                    if &**key == "spans"
                        && let Value::List(spans) = field
                    {
                        for span in spans.iter() {
                            if let Some(t) = span.field("t") {
                                texts.push(crate::auth::text(&t));
                            }
                        }
                    }
                }
                out.extend(texts);
                for (key, field) in fields.iter() {
                    if &**key == "spans" {
                        continue;
                    }
                    walk(field, out);
                }
            } else if let Value::List(items) = value {
                for item in items.iter() {
                    walk(item, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(value, &mut out);
        out.join("|")
    }

    #[test]
    fn newer_data_reaches_the_page_on_screen() {
        let source = r#"
            return function()
              return ui.column { gap = 8,
                ui.text { data.bot.name .. ":" .. tostring(#data.chats) },
              }
            end
        "#;
        let bot = "rev-data-2";
        let boards = boards();
        boards.answer(
            bot,
            ready_answer(source, "s1"),
            json!({ "bot": { "name": "Umi" }, "chats": [ {} ] }),
        );
        let page = crate::visuals::page_id(bot);
        let first = crate::visuals::snapshot(&page);
        assert!(zdt(&first.field("tree").expect("a tree")).contains("Umi:1"));


        // (A store moved: the same stamp, newer tables.)
        boards.answer(
            bot,
            ready_answer(source, "s1"),
            json!({ "bot": { "name": "Umi" }, "chats": [ {}, {}, {} ] }),
        );
        let second = crate::visuals::snapshot(&page);

        assert!(
            zdt(&second.field("tree").expect("a tree")).contains("Umi:3"),
            "newer data reaches the page on screen"
        );
        // (The registry's own stamp is what a Dashboard follows: it did not
        // ask the engine again, so the stamp is the one it had.)
        assert_eq!(boards.stamp_of(bot), "s1");
        crate::visuals::release_page(bot);
    }

    #[test]
    fn a_second_answer_at_one_stamp_never_turns_a_ready_page_missing() {
        // (The reviewer's probe: a device-less read of a bot whose home is on
        // another device answered `missing`, and wiped the ready page.)
        let bot = "rev-remote";
        let boards = boards();
        boards.answer(
            bot,
            ready_answer("return function() return ui.text 'remote' end", "s1"),
            Json::Null,
        );
        assert_eq!(boards.load_of(bot), "ready");
        // (The host is told about a change of tables, never a new read: the
        // `answer` of a missing file must not be what a data update becomes.)
        boards.apply_data(bot, json!({ "chats": [] }));
        assert_eq!(boards.load_of(bot), "ready", "the page stays");
        crate::visuals::release_page(bot);
    }

    #[test]
    fn a_page_that_asks_while_rendering_makes_nothing() {
        let bot = "rev-ask";
        let boards = boards();
        boards.answer(
            bot,
            ready_answer(
                r#"
                return function()
                  ui.open { what = "new-chat" }
                  return ui.text { "drawn" }
                end
                "#,
                "s1",
            ),
            Json::Null,
        );
        assert!(crate::dashboards::asks(bot).is_empty(), "drawing is not a press");
        crate::visuals::release_page(bot);
    }

    #[test]
    fn a_press_asks_once_and_a_redraw_asks_nothing_more() {
        let bot = "rev-press";
        let boards = boards();
        boards.answer(
            bot,
            ready_answer(
                r#"
                return function()
                  return ui.button { label = "Make", on_click = function()
                    ui.open { what = "new-chat" }
                  end }
                end
                "#,
                "s1",
            ),
            Json::Null,
        );
        let page = crate::visuals::page_id(bot);
        let snapshot = crate::visuals::snapshot(&page);
        let tree = snapshot.field("tree").expect("a tree").clone();
        let handler = find_button(&tree).expect("a button");
        crate::visuals::event(&page, handler, None);
        assert_eq!(crate::dashboards::asks(bot).len(), 1);
        crate::visuals::event(&page, handler, None);
        assert_eq!(crate::dashboards::asks(bot).len(), 1, "one click, one ask");
        crate::visuals::release_page(bot);
    }

    fn find_button(value: &Value) -> Option<u32> {
        if let Value::Map(fields) = value {
            let is_button = fields.iter().any(|(key, field)| {
                &**key == "k" && matches!(field, Value::Str(t) if &**t == "button")
            });
            if is_button {
                return fields
                    .iter()
                    .find(|(key, _)| &**key == "click")
                    .and_then(|(_, click)| match click {
                        Value::Num(n) => Some(*n as u32),
                        _ => None,
                    });
            }
            for (key, field) in fields.iter() {
                if &**key == "spans" {
                    continue;
                }
                if let Some(found) = find_button(field) {
                    return Some(found);
                }
            }
        } else if let Value::List(items) = value {
            for item in items.iter() {
                if let Some(found) = find_button(item) {
                    return Some(found);
                }
            }
        }
        None
    }

}

