//! Crosspond's AT-SPI2 operation helper (issue #412).
//!
//! Runs **inside** a Linux GUI machine, injected at start over a read-only
//! share (`-v <dir>:/run/crosspond:ro`) — never baked into the base image, so
//! updating the engine does not mean rebuilding and redistributing an image.
//! It is a static musl binary with no guest dependency beyond the D-Bus socket
//! and the accessibility bus the image already starts.
//!
//! One request in, one reply out: `zeron-atspi-helper '<json>'`. The engine
//! runs it through `smolvm machine exec` per action (about 60 ms round trip on
//! the machine this was spiked on), so there is no daemon to install, keep
//! alive, or leak when a machine is torn down.
//!
//! What it can do is what AT-SPI2 can do, which is why it is the default
//! operation surface: **find** elements by role and name, read their value,
//! bounds, states and actions, then **activate** them and **set** their value
//! or text — all by identity, never by coordinate, so a re-layout does not
//! make the next step land somewhere else.
//!
//! ```
//! {"action":"tree","depth":3,"max":80}
//! {"action":"find","role":"push button","nameContains":"Sign in"}
//! {"action":"activate","id":"@/org/a11y/atspi/accessible/42"}
//! {"action":"set_text","id":"@/org/a11y/atspi/accessible/7","text":"ada@example.com"}
//! ```
//!
//! An element's `id` is `<bus name>|<object path>`; a bare `@<path>` means the
//! same object on the bus the previous reply came from, which is what a caller
//! echoing an id back gets for free.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Value, json};

/// How long any one D-Bus call may take. A toolkit with a wedged main loop
/// must not hang the caller: the reply is an error the caller can act on.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// How many nodes one `tree` reply may carry before it stops and says so.
const DEFAULT_MAX: usize = 200;
const HARD_MAX: usize = 1000;

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const TEXT: &str = "org.a11y.atspi.Text";
const EDITABLE_TEXT: &str = "org.a11y.atspi.EditableText";
const VALUE: &str = "org.a11y.atspi.Value";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// The registry root, on the accessibility bus, whose children are the
/// applications that registered.
const REGISTRY_BUS: &str = "org.a11y.atspi.Registry";
const REGISTRY_ROOT: &str = "/org/a11y/atspi/accessible/root";

/// The AT-SPI state bits this helper reports, by index (`GetState` is a bit
/// array of two `u32`s).
const STATES: &[&str] = &[
    "active", "armed", "busy", "checked", "collapsed", "defunct", "editable", "enabled",
    "expandable", "expanded", "focusable", "focused", "hasTooltip", "horizontal", "iconified",
    "modal", "multiLine", "multiselectable", "opaque", "pressed", "resizable", "selectable",
    "selected", "sensitive", "showing", "singleLine", "stale", "transient", "vertical", "visible",
    "managesDescendants", "indeterminate", "truncated", "required", "invalidEntry",
    "supportsAutocompletion", "selectableText", "isDefault", "visited", "checkable", "hasPopup",
    "hasTree",
];

/// One accessible object: (bus name, object path).
type Ref = (String, String);

/// AT-SPI2's own reference type: `(so)`, a bus name and an object path. It is
/// not `(ss)` — the path is a D-Bus object path type — so it needs its own
/// shape rather than a tuple of strings (the mismatch is what a first run
/// against a real registry says).
#[derive(serde::Deserialize, zbus::zvariant::Type)]
struct AccessibleRef {
    bus: String,
    path: zbus::zvariant::OwnedObjectPath,
}

fn encode(r: &Ref) -> String {
    format!("{}|{}", r.0, r.1)
}

/// Parse an id back to a reference, filling the bus name from `default_bus`
/// when the caller sent a bare `@path`.
fn decode(id: &str, default_bus: Option<&str>) -> Result<Ref, String> {
    if let Some((bus, path)) = id.split_once('|') {
        if path.is_empty() {
            return Err(format!("`{id}` names no object path"));
        }
        return Ok((bus.to_owned(), path.to_owned()));
    }
    let path = id.strip_prefix('@').unwrap_or(id);
    if !path.starts_with('/') {
        return Err(format!(
            "`{id}` is not an element id: it is `<bus name>|<path>` or `@<path>` as a reply gives it"
        ));
    }
    let bus = default_bus.ok_or_else(|| {
        format!("`{id}` names no bus, and no earlier reply says which: call `tree` or `find` first, or give `bus`")
    })?;
    Ok((bus.to_owned(), path.to_owned()))
}

type Reply = Result<Value, String>;

fn main() {
    let request = match std::env::args().nth(1) {
        Some(text) => text,
        None => {
            println!("{}", failure("this helper takes one JSON request as its argument"));
            return;
        }
    };
    let request: Value = match serde_json::from_str(&request) {
        Ok(value) => value,
        Err(err) => {
            println!("{}", failure(&format!("request is not JSON: {err}")));
            return;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            println!("{}", failure(&format!("couldn't start a runtime: {err}")));
            return;
        }
    };
    let reply = runtime.block_on(run(request));
    // A closed stdout (the caller went away) is not a panic: the reply is lost
    // either way, and a stack trace would be the noisiest possible way to say
    // so.
    let text = serde_json::to_string(&reply).unwrap_or_else(|_| failure("reply is not JSON"));
    use std::io::Write as _;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

fn failure(message: &str) -> String {
    json!({ "error": message }).to_string()
}

async fn run(request: Value) -> Value {
    match dispatch(&request).await {
        Ok(reply) => reply,
        Err(message) => json!({ "error": message }),
    }
}

async fn dispatch(request: &Value) -> Reply {
    let action = request["action"].as_str().unwrap_or_default();
    let session = Session::open().await?;
    match action {
        "tree" => session
            .tree(
                request["depth"].as_u64().unwrap_or(3) as usize,
                request["max"].as_u64().unwrap_or(DEFAULT_MAX as u64) as usize,
                request["role"].as_str(),
                request["nameContains"].as_str(),
            )
            .await,
        "find" => {
            let node = session
                .find(
                    request["role"].as_str(),
                    request["name"].as_str(),
                    request["nameContains"].as_str(),
                    request["description"].as_str(),
                    request["max"].as_u64().unwrap_or(HARD_MAX as u64) as usize,
                )
                .await?;
            Ok(json!({ "match": node }))
        }
        "activate" => session.activate(request).await,
        "set_value" => session.set_value(request).await,
        "set_text" => session.set_text(request).await,
        "focus" => session.focus(request).await,
        "scroll" => session.scroll(request).await,
        other => Err(format!(
            "unknown action `{other}`: tree, find, activate, set_value, set_text, focus, scroll"
        )),
    }
}

/// A connected accessibility bus.
struct Session {
    connection: zbus::Connection,
    /// The last element this session touched, so a bare `@path` resolves
    /// against the bus its reply came from.
    last_bus: std::sync::Mutex<Option<String>>,
}

impl Session {
    async fn open() -> Result<Self, String> {
        // The accessibility bus has an address of its own; ask the session bus
        // for it, exactly as every a11y client does.
        let session = zbus::Connection::session()
            .await
            .map_err(|err| format!("no session bus (is dbus running in the machine?): {err}"))?;
        let reply = session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.a11y.Bus"),
                "GetAddress",
                &(),
            )
            .await
            .map_err(|err| format!("the accessibility bus isn't running (at-spi2-core): {err}"))?;
        let address: String = reply
            .body()
            .deserialize()
            .map_err(|err| format!("the accessibility bus address is unreadable: {err}"))?;
        let builder = zbus::connection::Builder::address(address.as_str())
            .map_err(|err| format!("the accessibility bus address is unusable: {err}"))?;
        let connection = builder
            .build()
            .await
            .map_err(|err| format!("couldn't connect to the accessibility bus at {address}: {err}"))?;
        Ok(Self {
            connection,
            last_bus: std::sync::Mutex::new(None),
        })
    }

    /// Call `interface.method` on one accessible, bounded by [`CALL_TIMEOUT`].
    async fn call(
        &self,
        object: &Ref,
        interface: &str,
        method: &str,
        body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) -> Result<zbus::Message, String> {
        let future = self.connection.call_method(
            Some(object.0.as_str()),
            object.1.as_str(),
            Some(interface),
            method,
            body,
        );
        tokio::time::timeout(CALL_TIMEOUT, future)
            .await
            .map_err(|_| format!("{interface}.{method} did not answer within {CALL_TIMEOUT:?}"))?
            .map_err(|err| format!("{interface}.{method} failed: {err}"))
    }

    async fn children(&self, object: &Ref) -> Result<Vec<Ref>, String> {
        let reply = self.call(object, ACCESSIBLE, "GetChildren", &()).await?;
        let refs: Vec<AccessibleRef> = reply
            .body()
            .deserialize()
            .map_err(|err| format!("GetChildren reply is unreadable: {err}"))?;
        Ok(refs
            .into_iter()
            .map(|reference| (reference.bus, reference.path.to_string()))
            .collect())
    }

    async fn applications(&self) -> Result<Vec<Ref>, String> {
        self.children(&(REGISTRY_BUS.to_owned(), REGISTRY_ROOT.to_owned()))
            .await
    }

    async fn root_for(&self, bus: &str) -> Result<Ref, String> {
        Ok((bus.to_owned(), REGISTRY_ROOT.replace("Registry", "accessible/root")))
    }

    /// Everything a caller needs to identify and act on one element.
    fn describe<'a>(
        &'a self,
        object: &'a Ref,
        depth_left: usize,
        max: &'a mut usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + 'a>> {
        Box::pin(self.describe_inner(object, depth_left, max))
    }

    async fn describe_inner(&self, object: &Ref, depth_left: usize, max: &mut usize) -> Result<Value, String> {
        if *max == 0 {
            return Ok(Value::Null);
        }
        *max -= 1;
        let (role, name, description) = self.identity(object).await;
        let states = self.states(object).await.unwrap_or_default();
        let bounds = self.bounds(object).await;
        let value = self.value(object).await;
        let actions = self.actions(object).await.unwrap_or_default();
        let mut node = json!({
            "id": encode(object),
            "role": role,
            "name": name,
            "bounds": bounds.map(|(x, y, w, h)| json!([x, y, w, h])),
            "states": states,
            "actions": actions,
        });
        if let Some(description) = description.filter(|d| !d.is_empty()) {
            node["description"] = json!(description);
        }
        if let Some(value) = value {
            node["value"] = json!(value);
        }
        if depth_left > 0 {
            let mut children = Vec::new();
            for child in self.children(object).await.unwrap_or_default() {
                if *max == 0 {
                    break;
                }
                let described = self.describe(&child, depth_left - 1, max).await?;
                if !described.is_null() {
                    children.push(described);
                }
            }
            if !children.is_empty() {
                node["children"] = Value::Array(children);
            }
        }
        if let Ok(mut last) = self.last_bus.lock() {
            *last = Some(object.0.clone());
        }
        Ok(node)
    }

    /// An accessible's role, name and description.
    ///
    /// Only `GetRoleName` is a method. `Name` and `Description` are
    /// **properties** of `org.a11y.atspi.Accessible` (they moved there from
    /// `GetName`/`GetDescription` methods), so they are read through
    /// `Properties.Get` — asking for the method fails with `UnknownMethod` on
    /// every current toolkit.
    async fn identity(&self, object: &Ref) -> (Option<String>, Option<String>, Option<String>) {
        let role = self
            .call(object, ACCESSIBLE, "GetRoleName", &())
            .await
            .ok()
            .and_then(|reply| reply.body().deserialize::<String>().ok());
        let name = self.property(object, ACCESSIBLE, "Name").await;
        let description = self.property(object, ACCESSIBLE, "Description").await;
        (role, name, description)
    }

    /// One string property, through `org.freedesktop.DBus.Properties.Get`.
    async fn property(&self, object: &Ref, interface: &str, name: &str) -> Option<String> {
        let reply = self
            .call(object, PROPERTIES, "Get", &(interface, name))
            .await
            .ok()?;
        let value = reply.body().deserialize::<zbus::zvariant::OwnedValue>().ok()?;
        String::try_from(value).ok()
    }

    /// The state bits that are set, as the names AT-SPI gives them.
    async fn states(&self, object: &Ref) -> Result<Vec<&'static str>, String> {
        let reply = self.call(object, ACCESSIBLE, "GetState", &()).await?;
        let bits: Vec<u32> = reply
            .body()
            .deserialize()
            .map_err(|err| format!("GetState reply is unreadable: {err}"))?;
        Ok(set_states(&bits))
    }

    async fn bounds(&self, object: &Ref) -> Option<(i32, i32, i32, i32)> {
        // SCREEN coordinates: what a screenshot is cropped by.
        let reply = self.call(object, COMPONENT, "GetExtents", &(0u32,)).await.ok()?;
        reply.body().deserialize::<(i32, i32, i32, i32)>().ok()
    }

    async fn value(&self, object: &Ref) -> Option<Value> {
        // A `Value` interface's CurrentValue is a property; a text field's
        // contents come from `Text.GetText`. A number stays a number so a
        // caller can compare it (a slider, a spinner).
        if let Ok(reply) = self
            .call(object, PROPERTIES, "Get", &(VALUE, "CurrentValue"))
            .await
            && let Ok(value) = reply.body().deserialize::<zbus::zvariant::OwnedValue>()
        {
            if let Ok(number) = f64::try_from(&value) {
                return Some(json!(number));
            }
            if let Ok(text) = String::try_from(value.clone()) {
                return Some(json!(text));
            }
        }
        if let Ok(reply) = self.call(object, TEXT, "GetText", &(0i32, -1i32)).await
            && let Ok(text) = reply.body().deserialize::<String>()
            && !text.is_empty()
        {
            return Some(json!(text));
        }
        None
    }

    /// The element's editable text, when it has any (`Text.GetText`), so a
    /// caller reads what it typed back from the tree.
    async fn text_of(&self, object: &Ref) -> Option<String> {
        let reply = self.call(object, TEXT, "GetText", &(0i32, -1i32)).await.ok()?;
        reply.body().deserialize::<String>().ok().filter(|text| !text.is_empty())
    }

    async fn actions(&self, object: &Ref) -> Result<Vec<String>, String> {
        let reply = self.call(object, ACTION, "GetActions", &()).await?;
        let actions: Vec<(String, String, String)> = reply
            .body()
            .deserialize()
            .map_err(|err| format!("GetActions reply is unreadable: {err}"))?;
        Ok(actions.into_iter().map(|(name, _, _)| name).collect())
    }

    async fn tree(
        &self,
        depth: usize,
        max: usize,
        role: Option<&str>,
        name_contains: Option<&str>,
    ) -> Reply {
        let mut budget = max.clamp(1, HARD_MAX);
        let wanted_role = role.map(str::to_ascii_lowercase);
        let wanted_name = name_contains.map(str::to_ascii_lowercase);
        let mut nodes = Vec::new();
        let mut applications = Vec::new();
        for app in self.applications().await? {
            let (app_role, app_name, _) = self.identity(&app).await;
            if matches_filters(app_role.as_deref(), app_name.as_deref(), wanted_role.as_deref(), wanted_name.as_deref()) {
                applications.push(json!({
                    "id": encode(&app),
                    "role": app_role,
                    "name": app_name,
                    "application": true,
                }));
            }
            for child in self.children(&app).await.unwrap_or_default() {
                if budget == 0 {
                    break;
                }
                let node = self.describe(&child, depth.saturating_sub(1), &mut budget).await?;
                if node.is_null() {
                    continue;
                }
                if matches_filters(
                    node["role"].as_str(),
                    node["name"].as_str(),
                    wanted_role.as_deref(),
                    wanted_name.as_deref(),
                ) {
                    nodes.push(node);
                }
            }
        }
        Ok(json!({
            "applications": applications,
            "nodes": nodes,
            "truncated": budget == 0,
        }))
    }

    async fn find(
        &self,
        role: Option<&str>,
        name: Option<&str>,
        name_contains: Option<&str>,
        description: Option<&str>,
        max: usize,
    ) -> Result<Value, String> {
        let wanted_role = role.map(str::to_ascii_lowercase);
        let wanted_name = name_contains.or(name).map(str::to_ascii_lowercase);
        let wanted_description = description.map(str::to_ascii_lowercase);
        let mut budget = max.clamp(1, HARD_MAX);
        let mut queue: Vec<(Ref, usize)> = Vec::new();
        for app in self.applications().await? {
            queue.push((app, 0));
        }
        let mut visited: HashSet<String> = HashSet::new();
        while let Some((object, depth)) = queue.pop() {
            if budget == 0 || depth > 64 {
                continue;
            }
            budget -= 1;
            let key = encode(&object);
            if !visited.insert(key.clone()) {
                continue;
            }
            let (found_role, found_name, found_description) = self.identity(&object).await;
            let role_ok = wanted_role
                .as_deref()
                .is_none_or(|want| found_role.as_deref().is_some_and(|r| r.eq_ignore_ascii_case(want)));
            let name_ok = wanted_name.as_deref().is_none_or(|want| {
                found_name
                    .as_deref()
                    .is_some_and(|name| name.to_ascii_lowercase().contains(want))
            });
            let description_ok = wanted_description.as_deref().is_none_or(|want| {
                found_description
                    .as_deref()
                    .is_some_and(|text| text.to_ascii_lowercase().contains(want))
            });
            if role_ok && name_ok && description_ok {
                if let Ok(mut last) = self.last_bus.lock() {
                    *last = Some(object.0.clone());
                }
                let mut node = self.describe(&object, 0, &mut 1).await?;
                node["id"] = json!(key);
                return Ok(node);
            }
            for child in self.children(&object).await.unwrap_or_default() {
                queue.push((child, depth + 1));
            }
        }
        Err(format!(
            "no element matched (role: {}, name contains: {}, description contains: {})",
            role.unwrap_or("*"),
            wanted_name.as_deref().unwrap_or("*"),
            wanted_description.as_deref().unwrap_or("*"),
        ))
    }

    fn resolve(&self, request: &Value) -> Result<Ref, String> {
        let id = request["id"]
            .as_str()
            .ok_or_else(|| "`id` is required (from `tree` or `find`)".to_owned())?;
        let default = request["bus"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| self.last_bus.lock().ok().and_then(|last| last.clone()));
        decode(id, default.as_deref())
    }

    async fn activate(&self, request: &Value) -> Reply {
        let object = self.resolve(request)?;
        let actions = self.actions(&object).await.unwrap_or_default();
        // `action` is this request's verb ("activate"); which of the
        // element's actions to perform is `actionName`.
        let wanted = request["actionName"].as_str().map(str::to_ascii_lowercase);
        // `click` is the default a caller means; then `activate`, then `press`,
        // then whatever single action the element offers.
        let index = match wanted.as_deref() {
            Some(name) => actions
                .iter()
                .position(|action| action.eq_ignore_ascii_case(name))
                .ok_or_else(|| {
                    format!(
                        "this element offers no action `{name}` (it offers: {})",
                        list(&actions)
                    )
                })?,
            // The default a caller means by "activate" is "do the thing the
            // element does": a button `click`, a menu item `click`, a dialog's
            // own `default.activate`. Names are matched as substrings so
            // toolkits' prefixed spellings (`default.activate`, `button.click`)
            // work; closing is never the default.
            None => ["click", "activate", "press", "toggle", "open", "select"]
                .iter()
                .find_map(|preferred| {
                    actions.iter().position(|action| {
                        let action = action.to_ascii_lowercase();
                        !action.contains("close") && !action.contains("cancel")
                            && action.contains(preferred)
                    })
                })
                .or_else(|| {
                    (actions.len() == 1 && !actions[0].to_ascii_lowercase().contains("close"))
                        .then_some(0)
                })
                .ok_or_else(|| {
                    format!(
                        "this element has no obvious action ({})",
                        if actions.is_empty() {
                            "it offers none: try the keyboard, or the element's child".to_owned()
                        } else {
                            format!("it offers: {} — name one with `actionName`", list(&actions))
                        }
                    )
                })?,
        };
        let reply = self.call(&object, ACTION, "DoAction", &(index as i32,)).await?;
        let did: bool = reply.body().deserialize().unwrap_or(false);
        if !did {
            return Err(format!(
                "the element refused the `{}` action",
                actions.get(index).cloned().unwrap_or_default()
            ));
        }
        self.after(&object, json!({ "activated": actions.get(index) })).await
    }

    async fn set_value(&self, request: &Value) -> Reply {
        let object = self.resolve(request)?;
        let number = request["value"]
            .as_f64()
            .ok_or_else(|| "`value` is required and must be a number".to_owned())?;
        self.call(
            &object,
            PROPERTIES,
            "Set",
            &(VALUE, "CurrentValue", zbus::zvariant::Value::F64(number)),
        )
        .await?;
        self.after(&object, json!({ "value": number })).await
    }

    async fn set_text(&self, request: &Value) -> Reply {
        let object = self.resolve(request)?;
        let text = request["text"]
            .as_str()
            .ok_or_else(|| "`text` is required".to_owned())?;
        // A GTK entry refuses `SetTextContents` until the edit is begun, and
        // an editor is told to begin one in two steps (`Text`'s caret). Both
        // are best effort: a widget that does not need them answers the
        // method anyway.
        let _ = self
            .call(&object, EDITABLE_TEXT, "SetTextContents", &(text,))
            .await;
        let after = self.text_of(&object).await;
        if after.as_deref() != Some(text) {
            // The other route a toolkit offers: `Replace` on the whole range.
            let length = after.as_deref().map(|s| s.chars().count() as i32).unwrap_or(0);
            let _ = self
                .call(&object, TEXT, "Replace", &(0i32, length.max(0), text))
                .await;
        }
        let now = self.text_of(&object).await;
        if now.as_deref() != Some(text) {
            return Err(format!(
                "the text did not take (it reads {:?}); is the element editable, and focused?",
                now
            ));
        }
        self.after(&object, json!({ "text": text })).await
    }

    async fn focus(&self, request: &Value) -> Reply {
        let object = self.resolve(request)?;
        let reply = self.call(&object, COMPONENT, "GrabFocus", &()).await?;
        let did: bool = reply.body().deserialize().unwrap_or(false);
        self.after(&object, json!({ "focused": did })).await
    }

    async fn scroll(&self, request: &Value) -> Reply {
        let object = self.resolve(request)?;
        // Scroll down by a screenful at a time; a caller that wants a number of
        // steps says `times`.
        let times = request["times"].as_u64().unwrap_or(1).clamp(1, 20);
        for _ in 0..times {
            self.call(&object, ACTION, "DoAction", &(scroll_action(&object, self).await?,))
                .await?;
        }
        self.after(&object, json!({ "scrolled": times })).await
    }

    /// The element as it is now, after an operation: the caller reads the
    /// difference (value, state, existence) rather than guessing.
    async fn after(&self, object: &Ref, done: Value) -> Reply {
        let mut budget = 1;
        let mut node = self.describe(object, 0, &mut budget).await?;
        node["done"] = done;
        Ok(node)
    }
}

async fn scroll_action(object: &Ref, session: &Session) -> Result<i32, String> {
    let actions = session.actions(object).await.unwrap_or_default();
    actions
        .iter()
        .position(|action| {
            action.eq_ignore_ascii_case("scroll down")
                || action.eq_ignore_ascii_case("scrollDown")
                || action.eq_ignore_ascii_case("down")
        })
        .map(|index| index as i32)
        .ok_or_else(|| {
            format!(
                "this element doesn't scroll (it offers: {})",
                list(&actions)
            )
        })
}

fn list(names: &[String]) -> String {
    if names.is_empty() {
        "nothing".to_owned()
    } else {
        names.join(", ")
    }
}

fn matches_filters(
    role: Option<&str>,
    name: Option<&str>,
    wanted_role: Option<&str>,
    wanted_name: Option<&str>,
) -> bool {
    let role_ok = wanted_role.is_none_or(|want| {
        role.is_some_and(|role| role.to_ascii_lowercase().contains(want))
    });
    let name_ok = wanted_name.is_none_or(|want| {
        name.is_some_and(|name| name.to_ascii_lowercase().contains(want))
    });
    role_ok && name_ok
}

fn set_states(bits: &[u32]) -> Vec<&'static str> {
    let mut out = Vec::new();
    for (name_index, name) in STATES.iter().enumerate() {
        let word = name_index / 32;
        let bit = name_index % 32;
        if bits.get(word).is_some_and(|word| word & (1 << bit) != 0) {
            out.push(*name);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_round_trips_with_its_bus() {
        let object = ("unix:1.42".to_owned(), "/org/a11y/atspi/accessible/7".to_owned());
        assert_eq!(decode(&encode(&object), None).unwrap(), object);
    }

    #[test]
    fn a_bare_path_takes_the_last_reply_s_bus() {
        assert_eq!(
            decode("@/org/a11y/atspi/accessible/7", Some("unix:1.42")).unwrap(),
            ("unix:1.42".to_owned(), "/org/a11y/atspi/accessible/7".to_owned())
        );
        assert!(decode("@/org/a11y/atspi/accessible/7", None).is_err());
        assert!(decode("not-an-id", Some("unix:1.42")).is_err());
    }

    #[test]
    fn states_are_named_by_bit() {
        // AT-SPI's state array is two `u32`s, bit 7 in the first word is
        // `enabled`; the first word's bit 0 is `active`.
        let bits = [0b0000_0000_0000_0000_0000_0000_1000_0001u32, 0];
        let named = set_states(&bits);
        assert!(named.contains(&"enabled"), "{named:?}");
        assert!(named.contains(&"active"), "{named:?}");
        assert!(!named.contains(&"editable"), "{named:?}");
    }

    #[test]
    fn a_role_and_name_filter_narrows_a_tree() {
        assert!(matches_filters(Some("push button"), Some("Sign in"), Some("button"), Some("sign")));
        assert!(!matches_filters(Some("push button"), Some("Sign in"), Some("button"), Some("out")));
        assert!(matches_filters(None, None, None, None));
    }
}
