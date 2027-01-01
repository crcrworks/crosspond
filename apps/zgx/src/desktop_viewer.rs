//! A task's Linux GUI machine, live in the right panel (issue #442).
//!
//! The panel's `desktop` tab shows the machine a conversation's task owns —
//! never one it names, so "one machine per task" is true of the UI as it is of
//! the agent — and lets the person take the pointer and keyboard when the
//! agent's work needs a hand.
//!
//! # How a frame gets here
//!
//! The engine mints a short-lived display ticket for the calling chat
//! (`DesktopTicket`) and this module follows the **incremental** RFB stream
//! that ticket opens (`WatchDesktop`): a full frame first, then only the
//! rectangles that changed. It stays connected while the tab is in front,
//! drawing each update into one `ImageData` the script shows with
//! `ui.image { src = "host:desktop:<tab>" }`.
//!
//! The rectangles are RGBA, base64 in the stream: the engine owns the RFB
//! connection (the display has no authentication of its own, so the ticket is
//! the door) and this side owns what zgx draws.
//!
//! # Takeover
//!
//! "Operate" is a switch, not a mode the viewer drifts into: while it is on,
//! this module sends the person's pointer and key events (`DesktopInput`) and
//! the engine refuses the agent's own input with a reason the agent reads and
//! the pane shows. Letting go gives the machine back; the pane then returns
//! the keyboard to where it was (a takeover over is the person wanting to
//! type to the agent again).
//!
//! # States
//!
//! - **none**: the task has started no machine. The viewer says so and never
//!   starts one itself: only Stop is the person's to press.
//! - **provisioning**: the task's machine exists (or is being made) and the
//!   runtime it runs on is still being fetched (issue #474): the pane says so
//!   with the download's progress, never a blank box that looks hung.
//! - **connecting**: a ticket was minted and the stream is opening.
//! - **connected**: frames are arriving.
//! - **expired**: the ticket aged out (2 minutes): the pane offers "get the
//!   screen again", which opens a new stream (and a new ticket).
//! - **error**: something else, in the engine's words.
//! - **stopped**: the person stopped the machine from here.
//!
//! Closing the tab (or the viewer) drops the stream and gives the machine
//! back; the machine itself keeps running, because the agent's work is not
//! the viewer's.

use std::{cell::Cell, cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

use base64::Engine as _;
use serde_json::{Map, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::engine::{self, rpc};
use crate::plugins::{json_value, value_json};

/// The machine's picture as the viewer keeps it: one RGBA buffer, blitted
/// into in place as rectangles arrive, and shown at most [`FLUSH`] apart.
///
/// Kept per tab so a reload, or a switch away and back, finds the last frame
/// rather than a blank pane. Blitting in place is what makes 30 fps possible:
/// a copy per rectangle would be a copy of the whole 1280×800 buffer for every
/// tile the guest drew.
struct Picture {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// How often a viewer shows what has arrived: at most one `host:` replacement
/// every this long (~30 fps). Rectangles arrive faster than a frame needs to
/// be drawn, and each replacement costs a GPU upload.
const FLUSH: std::time::Duration = std::time::Duration::from_millis(33);

impl Picture {
    /// A blank picture of the machine's size: what the viewer shows between
    /// the ticket and the first frame, and a black screen that is honest
    /// (nothing has arrived yet, and the pane says which stage it is in).
    fn blank(width: u32, height: u32) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        Self {
            width,
            height,
            rgba: vec![0u8; (width as usize) * (height as usize) * 4],
        }
    }

    /// Blit one RGBA rectangle into this picture, clipped to its bounds.
    fn blit(&mut self, x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) {
        let x32 = u32::from(x);
        let y32 = u32::from(y);
        let cols = u32::from(w).min(self.width.saturating_sub(x32));
        let rows = u32::from(h).min(self.height.saturating_sub(y32));
        if cols == 0 || rows == 0 {
            return;
        }
        let source_row = (u32::from(w) as usize) * 4;
        let dest_row = (self.width as usize) * 4;
        for row in 0..rows as usize {
            let from = row * source_row;
            if from + (cols as usize) * 4 > rgba.len() {
                return;
            }
            let to = (y32 as usize + row) * dest_row + (x32 as usize) * 4;
            self.rgba[to..to + (cols as usize) * 4]
                .copy_from_slice(&rgba[from..from + (cols as usize) * 4]);
        }
    }
}

/// One viewer: the stream it holds, the takeover it may hold, and the last
/// frame it drew.
struct Viewer {
    /// The tab's name in the picture's `host:` key (`desktop:<tab>`).
    name: String,
    chat: RefCell<String>,
    /// The device the chat's machine lives on when it is not this one
    /// (`targetDeviceId`): resolved from the chat row on open, so the stream,
    /// input, takeovers and the give-back on close reach the same host.
    device: RefCell<Option<String>>,
    /// The machine's pixels, blitted into as the stream delivers rectangles.
    picture: RefCell<Option<Picture>>,
    /// A `host:` replacement is already scheduled: rectangles that arrive
    /// before it draw into the same buffer instead of each uploading one.
    flushing: Cell<bool>,
    /// The stream, while the tab is in front and connected.
    watch: RefCell<Option<rpc::Watch>>,
    /// Whether the person has the pointer and keyboard.
    taken: Cell<bool>,
    /// Whether this viewer is following a machine whose runtime is being
    /// fetched (issue #474), and how many times it has asked so far: a newer
    /// open or a closed tab clears the flag, which is what stops the timer,
    /// and the count bounds a fetch that never finishes.
    following: Cell<bool>,
    follow_tries: Cell<u32>,
    /// What the pane is told: `desktop.state:<tab>`.
    state: Shared,
}

struct Viewers {
    hosts: RefCell<Vec<ScriptHost>>,
    by_tab: RefCell<HashMap<String, Rc<Viewer>>>,
    started: Cell<bool>,
}

thread_local! {
    static VIEWERS: Rc<Viewers> = Rc::new(Viewers {
        hosts: RefCell::new(Vec::new()),
        by_tab: RefCell::new(HashMap::new()),
        started: Cell::new(false),
    });
}

/// What the pane reads about a viewer: the stage word, the machine's size,
/// whether the person holds it, and why it stopped when it did.
fn state_value(
    stage: &str,
    size: Option<(u32, u32)>,
    taken: bool,
    reason: &str,
    owner: &str,
) -> Value {
    state_value_with(stage, size, taken, reason, owner, None)
}

/// [`state_value`], with one more field when a stage has something else to
/// carry (the runtime a `provisioning` machine is waiting for).
fn state_value_with(
    stage: &str,
    size: Option<(u32, u32)>,
    taken: bool,
    reason: &str,
    owner: &str,
    extra: Option<(&'static str, Value)>,
) -> Value {
    let mut fields: Vec<(&'static str, Value)> = vec![
        ("stage", Value::from(stage)),
        ("taken", Value::Bool(taken)),
        ("owner", Value::from(owner)),
    ];
    if let Some((width, height)) = size {
        fields.push(("width", Value::from(f64::from(width))));
        fields.push(("height", Value::from(f64::from(height))));
    }
    if !reason.is_empty() {
        fields.push(("reason", Value::from(reason)));
    }
    if let Some(extra) = extra {
        fields.push(extra);
    }
    Value::record(fields)
}

impl Viewer {
    fn size(&self) -> Option<(u32, u32)> {
        let picture = self.picture.borrow();
        picture.as_ref().map(|p| (p.width, p.height))
    }

    fn owner(&self) -> String {
        self.state
            .signal()
            .get()
            .field("owner")
            .map(crate::auth::text)
            .unwrap_or_default()
    }

    fn publish(&self, stage: &str, reason: &str, owner: &str) {
        self.state.set(state_value(
            stage,
            self.size(),
            self.taken.get(),
            reason,
            owner,
        ));
    }

    /// [`Self::publish`], for a stage that is about the runtime rather than the
    /// screen (issue #474): the pane reads `runtime` to say what a start is
    /// doing — downloading the pinned release, how far along, or why it could
    /// not — where a blank picture would say nothing.
    fn publish_runtime(&self, owner: &str, runtime: &Value) {
        self.state.set(state_value_with(
            "provisioning",
            self.size(),
            self.taken.get(),
            "",
            owner,
            Some(("runtime", runtime.clone())),
        ));
    }

    /// Draw the picture as this viewer's host image, now: every `ui.image`
    /// of it follows the replacement. Called for the blank first frame, and
    /// from the flush timer for each batch of rectangles.
    fn show_now(&self) {
        let name = self.name.clone();
        let Some((width, height, pixels)) = ({
            let picture = self.picture.borrow();
            picture
                .as_ref()
                .map(|p| (p.width, p.height, Arc::<[u8]>::from(p.rgba.clone())))
        }) else {
            return;
        };
        match zgx::image::ImageData::new(width, height, pixels) {
            Ok(image) => {
                let image = Arc::new(image);
                for host in VIEWERS.with(|v| v.hosts.borrow().clone()) {
                    host.image(&name, Some(image.clone()));
                }
            }
            Err(why) => eprintln!("zeron-zgx: desktop: a frame could not be drawn: {why}"),
        }
    }

    /// Draw soon: at most one replacement every [`FLUSH`]. Rectangles already
    /// in the buffer when it runs go up in the same upload, which is what
    /// keeps a burst of small damage from costing a full-buffer copy each.
    fn show_soon(self: &Rc<Self>) {
        if self.flushing.replace(true) {
            return;
        }
        let me = self.clone();
        engine::get().spawn(async move {
            zgx::timer::sleep(FLUSH).await;
            me.flushing.set(false);
            me.show_now();
        });
    }

    /// A blank picture of the machine's size, shown at once (the pane lays
    /// itself out by it before the first rectangle arrives).
    fn blank(&self, width: u32, height: u32) {
        *self.picture.borrow_mut() = Some(Picture::blank(width, height));
        self.show_now();
    }
}

/// A word for the screen from an engine error: "offline" when it could not be
/// reached, "expired" when the ticket aged out, else what it said.
fn said(error: String) -> String {
    if engine::outcome(&error) == "offline" {
        return "offline".into();
    }
    let lower = error.to_ascii_lowercase();
    if lower.contains("expired") {
        return "expired".into();
    }
    if lower.contains("unknown method") {
        return "This Crosspond does not know GUI machines: update it.".into();
    }
    error
}

/// One engine call, waiting for a connection first (as every host call does).
async fn call(method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
    engine::get().call(method, params).await
}

/// `params` with `targetDeviceId` when the chat's machine lives on another
/// device: the engine forwards the desktop call to the host that owns the
/// supervisor and its display, and `None` keeps it local.
fn routed(mut params: serde_json::Value, device: Option<&str>) -> serde_json::Value {
    if let Some(device) = device.filter(|device| !device.is_empty()) {
        params["targetDeviceId"] = json!(device);
    }
    params
}

/// One desktop call, routed to the chat's host device when it is another one.
async fn call_on(
    method: &str,
    params: serde_json::Value,
    device: Option<&str>,
) -> Result<serde_json::Value, String> {
    call(method, routed(params, device)).await
}

/// The device a chat's desktop calls go to: the chat row's `deviceId` when
/// that is another device, else `None`. Falls back to the viewer's saved
/// route when the chat row is not in hand (a close names only the tab).
fn target_for(chat: &str, viewer: Option<&Rc<Viewer>>) -> Option<String> {
    crate::chat::host_of(chat).or_else(|| {
        let viewer = viewer?;
        (viewer.chat.borrow().as_str() == chat)
            .then(|| viewer.device.borrow().clone())
            .flatten()
    })
}

fn text(value: Option<&Value>) -> String {
    value.map(crate::auth::text).unwrap_or_default()
}

/// The `chatId` a call carries: the session's chat (an agent's own machine is
/// never viewed, so this is always a person's call).
fn chat_of(arg: &Value) -> String {
    text(arg.field("chat"))
}

pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    engine::install(cx);
    let viewers = VIEWERS.with(Rc::clone);
    viewers.hosts.borrow_mut().push(host.clone());
    if !viewers.started.get() {
        viewers.started.set(true);
        // A new engine connection: every stream died with the last one. A
        // viewer says so rather than freezing on a frame that will not move.
        let v = viewers.clone();
        engine::get().on_connect(move |_| {
            for viewer in v.by_tab.borrow().values() {
                viewer.watch.borrow_mut().take();
                viewer.following.set(false);
                let owner = viewer.owner();
                viewer.publish("idle", "", &owner);
            }
        });
    }

    let v = viewers.clone();
    host.async_action("desktop.open", move |arg| {
        let v = v.clone();
        async move { open(v, arg).await }
    });
    host.action("desktop.close", move |arg| {
        let tab = text(arg.field("tab"));
        let viewer = VIEWERS.with(|v| v.by_tab.borrow().get(&tab).cloned());
        let Some(viewer) = viewer else { return };
        // Let go of the stream (the engine sees the socket close and drops
        // its half), give the machine back if it was taken, and forget the
        // picture: a closed viewer is not resumed by another tab.
        viewer.watch.borrow_mut().take();
        viewer.following.set(false);
        let gave_back = viewer.taken.replace(false);
        let chat = viewer.chat.borrow().clone();
        let device = target_for(&chat, Some(&viewer));
        VIEWERS.with(|v| v.by_tab.borrow_mut().remove(&tab));
        for host in VIEWERS.with(|v| v.hosts.borrow().clone()) {
            host.image(&viewer.name, None);
        }
        if gave_back {
            engine::get().spawn(async move {
                let _ = call_on(
                    "DesktopTakeover",
                    json!({ "on": false, "chatId": chat }),
                    device.as_deref(),
                )
                .await;
            });
        }
    });
    // The drawn box's points to the machine's pixels, and zgx's key event to
    // a chord the engine sends: asked from the script, which has the box.
    // The box's points to the machine's pixels, as `contain` draws it (the
    // picture centred in the box, one scale both ways), and zgx's key event to
    // a chord the engine sends: asked from the script, which has the box.
    host.function("desktop.map", |arg| {
        let n = |key: &str| arg.field(key).and_then(Value::as_f64).unwrap_or(0.0) as f32;
        let guest = (n("guestW").max(1.0) as u32, n("guestH").max(1.0) as u32);
        let box_points = (n("boxW"), n("boxH"));
        match map_contain((n("x"), n("y")), box_points, guest) {
            Some((x, y)) => Value::record([
                ("x", Value::from(f64::from(x))),
                ("y", Value::from(f64::from(y))),
            ]),
            // (A point on a black band is not the guest: the script drops the
            // event rather than sending it to a corner.)
            None => Value::Nil,
        }
    });
    host.function("desktop.chord", |arg| {
        let key = text(arg.field("key"));
        let held = |name: &str| arg.field(name).is_some_and(Value::truthy);
        match chord(&key, held("ctrl"), held("alt"), held("shift"), held("meta")) {
            Some(chord) => Value::from(chord.as_str()),
            None => Value::Nil,
        }
    });
    let v = viewers.clone();
    host.async_action("desktop.status", move |arg| {
        let v = v.clone();
        async move {
            let tab = text(arg.field("tab"));
            Ok(v.by_tab
                .borrow()
                .get(&tab)
                .map(|viewer| viewer.state.signal().get())
                .unwrap_or(Value::Nil))
        }
    });
    // Whether a chat (or its task) has a machine at all, and how it is doing
    // (issue #518): a thread's lane shows its Desktop action only while one is
    // running, and asking never starts one. `DesktopStatus` answers for the
    // chat the engine resolves, exactly as an opened viewer would.
    host.async_action("desktop.machine", move |arg| async move {
        let chat = chat_of(&arg);
        let device = crate::chat::host_of(&chat);
        let machine = call_on(
            "DesktopStatus",
            json!({ "chatId": chat }),
            device.as_deref(),
        )
        .await
        .map_err(said)?;
        // A runtime being fetched for a chat that has no machine is not a
        // machine (see [`owned_machine`]): the lane's action stays hidden.
        if !owned_machine(&machine) {
            return Ok(Value::Nil);
        }
        Ok(json_value(&machine))
    });
    // Every machine this device holds, for the panel's Desktop list (issue
    // #518): the supervisor's rows plus the owning task's or thread's title
    // and a chat that opens each one. Reading the list starts nothing.
    host.async_action("desktop.machines", move |_arg| async move {
        let machines = call("DesktopMachines", json!({}))
            .await
            .map_err(said)?;
        Ok(json_value(&machines))
    });
    let v = viewers.clone();
    host.async_action("desktop.takeover", move |arg| {
        let v = v.clone();
        async move { takeover(v, arg).await }
    });
    let v = viewers.clone();
    host.async_action("desktop.input", move |arg| {
        let v = v.clone();
        async move { input(v, arg).await }
    });
    let v = viewers.clone();
    host.async_action("desktop.stop", move |arg| {
        let v = v.clone();
        async move { stop(v, arg).await }
    });
}

/// `desktop.open { tab, chat }`: mint a ticket for the chat's machine and
/// start following its stream.
///
/// The caller says which tab it is (the tab's id), because that is the name
/// the picture and the viewer's state live under; the chat is the session's,
/// which is how the engine resolves the task's machine.
async fn open(v: Rc<Viewers>, arg: Value) -> Result<Value, String> {
    let tab = text(arg.field("tab"));
    let chat = chat_of(&arg);
    if tab.is_empty() {
        return Err("no tab".into());
    }
    let viewer = {
        let mut by_tab = v.by_tab.borrow_mut();
        match by_tab.get(&tab) {
            Some(viewer) => viewer.clone(),
            None => {
                let state = v
                    .hosts
                    .borrow()
                    .first()
                    .map(|host| host.shared(&format!("desktop.state:{tab}"), Value::Nil))
                    .ok_or("no window for this viewer")?;
                let viewer = Rc::new(Viewer {
                    name: format!("desktop:{tab}"),
                    chat: RefCell::new(chat.clone()),
                    device: RefCell::default(),
                    picture: RefCell::default(),
                    flushing: Cell::new(false),
                    watch: RefCell::default(),
                    taken: Cell::new(false),
                    following: Cell::new(false),
                    follow_tries: Cell::new(0),
                    state,
                });
                by_tab.insert(tab.clone(), viewer.clone());
                viewer
            }
        }
    };
    let same_chat = *viewer.chat.borrow() == chat;
    let device = crate::chat::host_of(&chat).or_else(|| {
        same_chat
            .then(|| viewer.device.borrow().clone())
            .flatten()
    });
    *viewer.chat.borrow_mut() = chat.clone();
    *viewer.device.borrow_mut() = device.clone();
    // The last frame, if this tab showed one before (a reload): draw it now,
    // so a picture never flashes away while a ticket is minted.
    if viewer.picture.borrow().is_some() {
        viewer.show_now();
    }
    let machine = call_on(
        "DesktopStatus",
        json!({ "chatId": chat.clone() }),
        device.as_deref(),
    )
    .await
    .map_err(said)?;
    if machine.is_null() {
        viewer.publish("none", "", "");
        return Ok(viewer.state.signal().get());
    }
    // A start that failed keeps its reason on the row (issue #474): show it
    // rather than the "no machine yet" page, which would be wrong the moment
    // after the engine said why.
    if machine["state"].as_str() == Some("error") {
        let why = machine["reason"].as_str().unwrap_or_default().to_owned();
        let owner = machine["owner"].as_str().unwrap_or_default().to_string();
        viewer.publish("error", &why, &owner);
        return Ok(viewer.state.signal().get());
    }
    // A machine that is still being made (issue #474) has no display yet: the
    // engine says so, and this follows the status by asking again until the
    // row is ready. Which of the two it is shows in the copy, and the viewer
    // publishes the runtime's state either way so the pane can tell them
    // apart: a runtime being fetched shows the download's numbers, an
    // ordinary boot says "starting the machine".
    if still_being_made(&machine) {
        let owner = machine["owner"].as_str().unwrap_or_default().to_string();
        viewer.publish_runtime(&owner, &json_value(&machine["runtime"]));
        follow_provisioning(viewer.clone(), chat.clone(), owner, device);
        return Ok(viewer.state.signal().get());
    }
    let owner = machine["owner"].as_str().unwrap_or_default().to_string();
    let size = machine["size"].as_array().and_then(|size| {
        Some((
            size.first().and_then(serde_json::Value::as_u64)? as u32,
            size.get(1).and_then(serde_json::Value::as_u64)? as u32,
        ))
    });
    if let Some((width, height)) = size
        && viewer.picture.borrow().is_none()
    {
        viewer.blank(width, height);
    }
    // `DesktopStatus` carries the runtime a start would use (issue #474). A
    // machine the engine is still making because it is fetching that runtime
    // is a thing to say, not a timeout to wait out: the download is the
    // engine's, so the pane reports it with the progress the status carries.
    if let Some(runtime) = machine.get("runtime")
        && runtime["state"].as_str() == Some("downloading")
    {
        viewer.publish_runtime(&owner, &json_value(runtime));
        return Ok(viewer.state.signal().get());
    }
    viewer.publish("connecting", "", &owner);
    let ticket = call_on(
        "DesktopTicket",
        json!({ "chatId": chat.clone() }),
        device.as_deref(),
    )
    .await
    .map_err(|error| {
            let why = said(error);
            viewer.publish(
                if why == "expired" { "expired" } else { "error" },
                &why,
                &owner,
            );
            why
        })?;
    let Some(ticket_id) = ticket["ticket"].as_str().map(str::to_owned) else {
        // A machine that is still being made has no display yet — and the
        // reason it has none is usually its runtime (issue #474): this is the
        // moment the engine is downloading it, so the pane says that, with the
        // progress it can read, instead of a generic refusal. Anything else is
        // the engine's own words.
        let why = ticket["error"]
            .as_str()
            .unwrap_or("no display ticket")
            .to_owned();
        let runtime = match call_on("DesktopRuntime", json!({}), device.as_deref()).await {
            Ok(runtime) if runtime["state"].is_string() => runtime,
            _ => {
                viewer.publish("error", &why, &owner);
                return Ok(viewer.state.signal().get());
            }
        };
        let state = runtime["state"].as_str().unwrap_or_default();
        if state == "downloading" || state == "absent" {
            viewer.publish_runtime(&owner, &json_value(&runtime));
        } else {
            let said = runtime["reason"].as_str().unwrap_or_default();
            viewer.publish("error", if said.is_empty() { &why } else { said }, &owner);
        }
        return Ok(viewer.state.signal().get());
    };
    follow(viewer.clone(), ticket_id, owner.clone(), device);
    Ok(viewer.state.signal().get())
}

/// Whether a `DesktopStatus` names a machine this chat owns.
///
/// The engine answers a machine-less chat with a **placeholder** while the
/// pinned runtime is being fetched for somebody (issue #474): it carries the
/// download's progress so an opened pane can say what a start is doing, but it
/// is not a machine — it has no `machine`, `size` or `viewer`, and it is
/// answered for every chat, including threads that never started one. A lane's
/// Desktop action is read through this (issue #518), so the action cannot
/// appear over no machine just because the first fetch of the day is running.
fn owned_machine(machine: &serde_json::Value) -> bool {
    machine["machine"]
        .as_str()
        .is_some_and(|name| !name.is_empty())
}

/// Whether a `DesktopStatus` is a machine that is still being made (issue
/// #474): the row says `provisioning`, or the runtime it reports is
/// `downloading`. Either way there is no display to mint a ticket for yet, and
/// the pane follows the status until there is one.
fn still_being_made(machine: &serde_json::Value) -> bool {
    machine["state"].as_str() == Some("provisioning")
        || machine["runtime"]["state"].as_str() == Some("downloading")
}

/// How long the pane waits between asking about a machine whose runtime is
/// being fetched (issue #474), and how many times it asks before giving up on
/// the fetch ever finishing. The download is ~46 MB: at this pace the pane
/// follows it about once a second without a polling loop of its own.
const PROVISIONING_POLL: std::time::Duration = std::time::Duration::from_millis(1000);
/// A fetch that never ends (or ended in a failure the engine keeps reporting)
/// stops being followed after this many asks: the pane then says so and
/// `desktop.open` is the person's to press again.
const PROVISIONING_TRIES: u32 = 300;

/// Keep the pane on a machine the engine is still making because it is
/// fetching the runtime: ask `DesktopStatus` again a beat later, publish what
/// it says, and — once the runtime is there and the machine is no longer
/// `provisioning` — start the viewer again through its ordinary path, which
/// mints the ticket and follows the stream.
///
/// A *call* rather than a stream (a status has no stream of its own), which is
/// why this is a timer: one ask at a time, cancelled by closing the tab or by
/// a newer open, and bounded so a fetch that never completes cannot leave a
/// loop behind.
fn follow_provisioning(
    viewer: Rc<Viewer>,
    chat: String,
    owner: String,
    device: Option<String>,
) {
    // (A newer open, or a closed tab, clears this: the timer below checks it
    // before every ask, which is what makes "follow the fetch" cancellable.)
    viewer.following.set(true);
    let me = viewer.clone();
    let who = owner.clone();
    let tries = viewer.follow_tries.get();
    if tries >= PROVISIONING_TRIES {
        me.following.set(false);
        me.publish(
            "error",
            "the runtime is still being fetched; get the screen again once it is done",
            &who,
        );
        return;
    }
    me.follow_tries.set(tries + 1);
    engine::get().spawn(async move {
        zgx::timer::sleep(PROVISIONING_POLL).await;
        if !me.following.get() {
            return;
        }
        let machine = match call_on(
            "DesktopStatus",
            json!({ "chatId": chat.clone() }),
            device.as_deref(),
        )
        .await
        {
            Ok(machine) => machine,
            Err(error) => {
                me.following.set(false);
                me.publish("error", &said(error), &who);
                return;
            }
        };
        if machine.is_null() {
            me.following.set(false);
            me.publish("none", "", "");
            return;
        }
        let runtime = machine
            .get("runtime")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        if still_being_made(&machine) {
            me.publish_runtime(&who, &json_value(&runtime));
            follow_provisioning(me, chat, who, device);
            return;
        }
        // The runtime is no longer being fetched. A failed one says why, and
        // the pane shows the engine's words rather than pretending a machine
        // exists; anything else hands back to `open`, which mints a ticket —
        // the machine may not have registered its display until now.
        if runtime["state"].as_str() == Some("failed") {
            let said = runtime["reason"].as_str().unwrap_or_default().to_owned();
            me.following.set(false);
            me.publish("error", &said, &who);
            return;
        }
        me.following.set(false);
        // The tab's id, not the picture's name (`desktop:<tab>`): an open is
        // keyed by what the script asked with.
        let name = me.name.clone();
        let Some(tab) = name.strip_prefix("desktop:").map(str::to_owned) else {
            return;
        };
        let arg = Value::record([
            ("tab", Value::from(tab.as_str())),
            ("chat", Value::from(chat.as_str())),
        ]);
        match open(VIEWERS.with(Rc::clone), arg).await {
            Ok(_) => {}
            Err(error) => me.publish("error", &error, &who),
        }
    });
}

/// Follow a ticket's stream until it ends: the first frame whole, then each
/// update blitted into the picture and published.
fn follow(viewer: Rc<Viewer>, ticket: String, owner: String, device: Option<String>) {
    let me = viewer.clone();
    let who = owner.clone();
    let drawn = viewer.clone();
    let watching = owner.clone();
    let Some(rpc) = engine::get().current() else {
        // (No engine yet: the pane shows `connecting` until `on_connect`
        // starts it again, which it does because the tab asks again.)
        viewer.publish("idle", "offline", &owner);
        return;
    };
    let watch = rpc.watch_ending(
        "WatchDesktop",
        routed(json!({ "ticket": ticket }), device.as_deref()),
        move |item| {
            let viewer = drawn.clone();
            let Some(width) = item["width"].as_u64().map(|w| w as u32) else {
                return;
            };
            let height = item["height"].as_u64().unwrap_or(0) as u32;
            let Some(data) = item["rgba"]
                .as_str()
                .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            else {
                return;
            };
            let Some((x, y, w, h)) = rect_of(&item) else {
                return;
            };
            {
                let mut picture = viewer.picture.borrow_mut();
                let needs_blank = picture
                    .as_ref()
                    .is_none_or(|p| p.width != width || p.height != height);
                if needs_blank {
                    *picture = Some(Picture::blank(width, height));
                }
                if let Some(picture) = picture.as_mut() {
                    picture.blit(x, y, w, h, &data);
                }
            }
            // (Drawn at most every `FLUSH`: the rectangles arriving between
            // two draws go up together, one upload for all of them.)
            viewer.show_soon();
            viewer.publish("connected", "", &watching);
        },
        move |why| {
            let said = said(why);
            let stage = if said == "expired" {
                "expired"
            } else {
                "error"
            };
            me.publish(stage, &said, &owner);
        },
    );
    *viewer.watch.borrow_mut() = Some(watch);
    viewer.publish("connecting", "", &who);
}

fn rect_of(item: &serde_json::Value) -> Option<(u16, u16, u16, u16)> {
    Some((
        item["x"].as_u64()? as u16,
        item["y"].as_u64()? as u16,
        item["w"].as_u64()? as u16,
        item["h"].as_u64()? as u16,
    ))
}

async fn takeover(v: Rc<Viewers>, arg: Value) -> Result<Value, String> {
    let tab = text(arg.field("tab"));
    let chat = chat_of(&arg);
    let on = arg.field("on").is_some_and(Value::truthy);
    let viewer = v.by_tab.borrow().get(&tab).cloned();
    let device = target_for(&chat, viewer.as_ref());
    call_on(
        "DesktopTakeover",
        json!({ "on": on, "chatId": chat }),
        device.as_deref(),
    )
    .await
    .map_err(said)?;
    match viewer {
        Some(viewer) => {
            viewer.taken.set(on);
            let owner = viewer.owner();
            let stage = if viewer.watch.borrow().is_some() {
                "connected"
            } else {
                "idle"
            };
            viewer.publish(stage, "", &owner);
            Ok(viewer.state.signal().get())
        }
        None => Ok(Value::record([("taken", Value::Bool(on))])),
    }
}

/// The person's input, as the engine's `DesktopInput` takes it: a pointer
/// move or press, a wheel step, a key chord, or one key event.
async fn input(v: Rc<Viewers>, arg: Value) -> Result<Value, String> {
    let tab = text(arg.field("tab"));
    if tab.is_empty() {
        return Err("no tab".into());
    }
    let chat = chat_of(&arg);
    let viewer = v.by_tab.borrow().get(&tab).cloned();
    let device = target_for(&chat, viewer.as_ref());
    let mut params = Map::new();
    params.insert("chatId".into(), json!(chat));
    for field in [
        "kind", "x", "y", "buttons", "wheel", "keysym", "down", "key", "text",
    ] {
        if let Some(value) = arg.field(field) {
            params.insert(field.to_owned(), value_json(value));
        }
    }
    call_on(
        "DesktopInput",
        serde_json::Value::Object(params),
        device.as_deref(),
    )
    .await
    .map_err(said)?;
    Ok(Value::Nil)
}

async fn stop(v: Rc<Viewers>, arg: Value) -> Result<Value, String> {
    let tab = text(arg.field("tab"));
    let chat = chat_of(&arg);
    let viewer = v.by_tab.borrow().get(&tab).cloned();
    let device = target_for(&chat, viewer.as_ref());
    call_on("DesktopStop", json!({ "chatId": chat }), device.as_deref())
        .await
        .map_err(|error| {
            let why = said(error);
            if let Some(viewer) = v.by_tab.borrow().get(&tab) {
                let owner = viewer.owner();
                viewer.publish("error", &why, &owner);
            }
            why
        })?;
    if let Some(viewer) = viewer {
        viewer.watch.borrow_mut().take();
        viewer.publish("stopped", "", "");
    }
    Ok(Value::Nil)
}

/// Where the person's pointer is, in the machine's own pixels, for a picture
/// drawn with `fit = "contain"` in a box of `box` points.
///
/// The picture is scaled by one factor on both axes and centred, so a box of
/// another aspect than the machine's has black bands above/below (or left/
/// right) that are **not** the guest: a point inside a band maps to nothing
/// (`None`), and a point inside the picture is offset by the centring and
/// divided by the scale. Dividing by the whole box instead — as this did
/// before — is right only at the picture's middle, which is the one point a
/// test that clicks the middle cannot tell apart.
///
/// Kept here (and tested) rather than in the script: a click landing a quarter
/// screen off is a bug nobody reports, they just click again.
pub fn map_contain(
    point: (f32, f32),
    box_points: (f32, f32),
    guest: (u32, u32),
) -> Option<(u16, u16)> {
    let (box_w, box_h) = box_points;
    let (guest_w, guest_h) = (guest.0 as f32, guest.1 as f32);
    if box_w <= 0.0 || box_h <= 0.0 || guest_w <= 0.0 || guest_h <= 0.0 {
        return None;
    }
    let scale = (box_w / guest_w).min(box_h / guest_h);
    if scale <= 0.0 {
        return None;
    }
    let (drawn_w, drawn_h) = (guest_w * scale, guest_h * scale);
    let (left, top) = ((box_w - drawn_w) / 2.0, (box_h - drawn_h) / 2.0);
    let (x, y) = (point.0 - left, point.1 - top);
    if !(0.0..=drawn_w).contains(&x) || !(0.0..=drawn_h).contains(&y) {
        return None;
    }
    let axis =
        |local: f32, guest: f32| -> u16 { (local / scale).round().clamp(0.0, guest - 1.0) as u16 };
    Some((axis(x, guest_w), axis(y, guest_h)))
}

/// An X11 keysym for one of zgx's key events (`key`, and the modifiers held),
/// or `None` for a key the guest has no single keysym for.
///
/// This is the person's keyboard, so a key is one event with the modifiers
/// held beside it: `ui`'s `on_key` gives the key and what was held, and the
/// viewer sends the modifiers down, the key down and up, the modifiers up.
pub fn chord(key: &str, ctrl: bool, alt: bool, shift: bool, meta: bool) -> Option<String> {
    // The names the engine's `input::keysym` knows, and nothing invented: a
    // key this cannot name is dropped rather than sent as something else.
    const NAMED: &[&str] = &[
        "return",
        "enter",
        "tab",
        "escape",
        "esc",
        "backspace",
        "delete",
        "insert",
        "home",
        "end",
        "pageup",
        "pagedown",
        "left",
        "up",
        "right",
        "down",
        "space",
        "menu",
    ];
    let lower = key.to_ascii_lowercase();
    let body = if key.chars().count() == 1 {
        key.to_owned()
    } else if NAMED.contains(&lower.as_str()) {
        // (The engine's own spelling: `Return`, `PageUp`, …)
        match lower.as_str() {
            "return" | "enter" => "Return".to_owned(),
            "esc" => "Escape".to_owned(),
            "pageup" => "PageUp".to_owned(),
            "pagedown" => "PageDown".to_owned(),
            "space" => "space".to_owned(),
            other => {
                let mut chars = other.chars();
                let mut out = String::new();
                if let Some(first) = chars.next() {
                    out.extend(first.to_uppercase());
                }
                out.push_str(chars.as_str());
                out
            }
        }
    } else if lower
        .strip_prefix('f')
        .and_then(|n| n.parse::<u32>().ok())
        .is_some_and(|n| (1..=12).contains(&n))
    {
        lower.to_ascii_uppercase()
    } else {
        return None;
    };
    let mut parts: Vec<&str> = Vec::new();
    if ctrl {
        parts.push("ctrl");
    }
    if alt {
        parts.push("alt");
    }
    if shift {
        parts.push("shift");
    }
    if meta {
        parts.push("meta");
    }
    let mut out = parts.join("+");
    if !out.is_empty() {
        out.push('+');
    }
    out.push_str(&body);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(picture: &Picture, x: usize, y: usize) -> Vec<u8> {
        let pixels = &picture.rgba;
        let row = picture.width as usize;
        pixels[(y * row + x) * 4..(y * row + x) * 4 + 4].to_vec()
    }

    #[test]
    fn a_remote_chats_desktop_call_names_its_host_device() {
        // The chat row's device (resolved by `host_of`) is the `targetDeviceId`
        // the engine forwards on; a local chat names none, so the call stays
        // here rather than sending this device's own id.
        let named = routed(json!({ "chatId": "chat-a" }), Some("studio"));
        assert_eq!(named["targetDeviceId"], "studio", "{named}");
        assert_eq!(named["chatId"], "chat-a", "{named}");
        for device in [None, Some("")] {
            let local = routed(json!({ "chatId": "chat-a" }), device);
            assert!(local.get("targetDeviceId").is_none(), "{local}");
        }
        // The stream carries the same target as the ticket that opened it.
        let watch = routed(json!({ "ticket": "t-1" }), Some("studio"));
        assert_eq!(watch["targetDeviceId"], "studio", "{watch}");
    }

    #[test]
    fn a_rectangle_lands_where_the_picture_says_and_is_clipped_at_its_edge() {
        let mut picture = Picture::blank(4, 3);
        picture.blit(1, 1, 2, 1, &[9, 8, 7, 255, 9, 8, 7, 255]);
        assert_eq!(at(&picture, 1, 1), vec![9, 8, 7, 255]);
        assert_eq!(at(&picture, 2, 1), vec![9, 8, 7, 255]);
        assert_eq!(at(&picture, 0, 0), vec![0, 0, 0, 0]);
        // Running off the right edge keeps the part inside.
        let mut pixels = vec![0u8; 4 * 4];
        for byte in pixels.chunks_mut(4) {
            byte.copy_from_slice(&[1, 1, 1, 1]);
        }
        picture.blit(3, 0, 4, 1, &pixels);
        assert_eq!(at(&picture, 3, 0), vec![1, 1, 1, 1]);
        assert_eq!(at(&picture, 0, 0), vec![0, 0, 0, 0]);
        // And past the bottom edge draws nothing.
        picture.blit(0, 9, 1, 1, &[5, 5, 5, 255]);
        assert_eq!(at(&picture, 0, 0), vec![0, 0, 0, 0]);
    }

    #[test]
    fn a_click_maps_from_the_picture_as_contain_draws_it() {
        // The box matches the machine's aspect: one scale, no bands, and the
        // middle is the middle.
        let guest = (1280, 800);
        assert_eq!(
            map_contain((320.0, 200.0), (640.0, 400.0), guest),
            Some((640, 400))
        );
        assert_eq!(map_contain((0.0, 0.0), (640.0, 400.0), guest), Some((0, 0)));
        assert_eq!(
            map_contain((640.0, 400.0), (640.0, 400.0), guest),
            Some((1279, 799))
        );
        // The picture's own far edge maps to the last pixel; past it is not
        // the guest (a drag that left the picture is dropped, not clamped).
        assert_eq!(
            map_contain((640.0, 400.0), (640.0, 400.0), guest),
            Some((1279, 799))
        );
        assert_eq!(map_contain((700.0, 200.0), (640.0, 400.0), guest), None);
        // A box taller than the machine's aspect: the picture is drawn
        // 1280-wide and *centred*, with bands above and below. The review's
        // own shape: a 518×820 box draws it 518×323.75, 248.125 points in
        // from the top, so 10 points down is the guest's y≈25 — not the 252 a
        // box-division would give (and 24.7 rounds to 25).
        assert_eq!(
            map_contain((259.0, 248.125 + 10.0), (518.0, 820.0), guest),
            Some((640, 25))
        );
        // A point in the band is not the guest at all.
        assert_eq!(map_contain((259.0, 10.0), (518.0, 820.0), guest), None);
        assert_eq!(map_contain((259.0, 810.0), (518.0, 820.0), guest), None);
        // And a box wider than the picture: bands left and right. A
        // 1000×400 box draws the picture 640×400, 180 points in from the
        // left, so 180+320=500 is its middle.
        assert_eq!(
            map_contain((500.0, 200.0), (1000.0, 400.0), guest),
            Some((640, 400))
        );
        assert_eq!(
            map_contain((180.0, 200.0), (1000.0, 400.0), guest),
            Some((0, 400))
        );
        assert_eq!(map_contain((10.0, 200.0), (1000.0, 400.0), guest), None);
        // A box with no room is no point.
        assert_eq!(map_contain((1.0, 1.0), (0.0, 0.0), guest), None);
    }

    #[test]
    fn only_a_row_that_names_a_machine_is_one_a_lane_may_offer() {
        // Issue #518, found in review: `DesktopStatus` answers a machine-less
        // chat with a placeholder while the pinned runtime is fetched for
        // somebody (issue #474), and that placeholder says `provisioning`.
        assert!(!owned_machine(&json!({
            "owner": "chat-plain",
            "state": "provisioning",
            "runtime": { "state": "downloading", "received": 12, "total": 46 },
            "taken": false
        })));
        assert!(!owned_machine(&serde_json::Value::Null));
        assert!(!owned_machine(&json!({ "owner": "task-a", "state": "ready", "machine": "" })));
        // A real machine, ready or still being made, is the chat's own.
        assert!(owned_machine(&json!({
            "owner": "task-a",
            "machine": "crosspond-task-a",
            "state": "ready"
        })));
        assert!(owned_machine(&json!({
            "owner": "task-a",
            "machine": "crosspond-task-a",
            "state": "provisioning"
        })));
    }

    #[test]
    fn a_status_is_still_being_made_only_until_the_machine_is_ready() {
        // Issue #474: the viewer follows a machine that is still being made —
        // a first-use runtime fetch or an ordinary boot — and stops once the
        // row is ready. Which *copy* the pane shows is the panel's rule, on
        // the same runtime state (`zgx test ui "an ordinary start says it is
        // starting"`), so there is one predicate here, not two.
        // A first-use fetch: the row is provisioning and no bytes are done.
        assert!(still_being_made(&json!({
            "owner": "task-a", "state": "provisioning",
            "runtime": { "state": "downloading", "received": 12 }
        })));
        // An ordinary boot (a restart, a second task): the runtime is there.
        assert!(still_being_made(&json!({
            "owner": "task-a", "state": "provisioning",
            "runtime": { "state": "ready", "path": "/data/runtime/smolvm-1.40.4/smolvm" }
        })));
        // The fetch landed while the row was still provisioning: still being
        // made, and the pane has flipped to "starting the machine".
        assert!(still_being_made(&json!({
            "owner": "task-a", "state": "ready",
            "runtime": { "state": "downloading" }
        })));
        // Ready: the viewer mints its ticket and watches the display.
        assert!(!still_being_made(&json!({
            "owner": "task-a", "state": "ready",
            "runtime": { "state": "ready" }
        })));
        assert!(!still_being_made(&serde_json::Value::Null));
        // A failure is not "still being made": the pane says why instead of
        // following a fetch that is over.
        assert!(!still_being_made(&json!({
            "owner": "task-a", "state": "error",
            "reason": "no network",
            "runtime": { "state": "failed" }
        })));
    }

    #[test]
    fn a_provisioning_state_carries_the_runtime_a_start_is_waiting_for() {
        // Issue #474: the pane says "fetching its runtime, 12 of 46 MB"
        // rather than drawing a blank screen over a download it cannot see.
        let runtime =
            json!({ "state": "downloading", "version": "1.40.4", "received": 12, "total": 46 });
        let value = state_value_with(
            "provisioning",
            Some((1280, 800)),
            false,
            "",
            "task-a",
            Some(("runtime", json_value(&runtime))),
        );
        assert_eq!(value.field("stage"), Some(&Value::from("provisioning")));
        let carried = value.field("runtime").expect("the runtime is carried");
        assert_eq!(carried.field("state"), Some(&Value::from("downloading")));
        assert_eq!(carried.field("received"), Some(&Value::from(12.0)));
        // A stage that has no runtime to talk about does not grow one.
        let idle = state_value("none", None, false, "", "");
        assert!(idle.field("runtime").is_none());
    }

    #[test]
    fn a_state_says_the_stage_and_never_a_machine_it_does_not_know() {
        let none = state_value("none", None, false, "", "");
        assert_eq!(none.field("stage"), Some(&Value::from("none")));
        assert!(none.field("width").is_none());
        let live = state_value("connected", Some((1280, 800)), true, "", "task-a");
        assert_eq!(live.field("stage"), Some(&Value::from("connected")));
        assert_eq!(live.field("width"), Some(&Value::from(1280.0)));
        assert_eq!(live.field("taken"), Some(&Value::Bool(true)));
        assert_eq!(live.field("owner"), Some(&Value::from("task-a")));
    }

    #[test]
    fn an_expired_ticket_is_named_as_such_offline_is_offline_and_an_old_engine_says_so() {
        assert_eq!(said("that display ticket has expired".into()), "expired");
        assert_eq!(said("offline".into()), "offline");
        assert!(said("unknown method WatchDesktop".into()).contains("update"));
    }

    #[test]
    fn a_key_with_its_modifiers_becomes_a_chord_the_engine_knows() {
        assert_eq!(
            chord("l", true, false, false, false).as_deref(),
            Some("ctrl+l")
        );
        assert_eq!(
            chord("enter", false, false, false, false).as_deref(),
            Some("Return")
        );
        assert_eq!(
            chord("Tab", true, true, false, false).as_deref(),
            Some("ctrl+alt+Tab")
        );
        assert_eq!(
            chord("a", false, false, true, false).as_deref(),
            Some("shift+a")
        );
        assert_eq!(chord("not-a-key", false, false, false, false), None);
    }

    #[test]
    fn a_picture_is_blank_until_something_arrives() {
        let picture = Picture::blank(2, 2);
        assert_eq!(picture.width, 2);
        assert_eq!(picture.rgba.len(), 16);
        assert!(picture.rgba.iter().all(|byte| *byte == 0));
    }
}
