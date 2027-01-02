//! The tabs: one registry by owner, one queue by tab, and the acts a caller
//! takes on them (issue #472).
//!
//! The host that owns the pages (`apps/zgx/src/browser.rs`) gives the registry
//! a way to make one ([`Pages`]) and tells it when a page moved on
//! ([`Registry::changed`]); everything else — who may name which tab, what a
//! snapshot holds, which refs are still good, and how two calls on one page are
//! ordered — lives here so it is tested without a window.
//!
//! **One queue per tab, not one for the service.** A call holds its tab's
//! queue for as long as it runs (a page's script can take a second); another
//! tab's call takes its own queue and goes ahead. The table itself is a
//! `RefCell` on the host's thread and no borrow of it is held across an await.
//!
//! **A ref belongs to its element, not to one snapshot.** Reading the page
//! again keeps the ref of every node still there, and gives a new number only
//! to a new node; `close` drops the page and its refs, and a replaced document
//! retires them all. A ref names its document's generation (`e12@3`), so a
//! page that starts its numbering over after a navigation hands out `e12`
//! again and the old `e12` still names no node at all (issues #533, #553).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use zeron_proto::browser::{
    ACTIONS, BrowserCall, BrowserError, BrowserHandoffOutcome, BrowserLoginRequest, BrowserReply,
    BrowserSecretHandoff, HANDOFF_TTL_MS, MAX_WAIT_MS, Snapshot, StaleCause, TabInfo,
};

use crate::{PERSON, Page};
use crate::script::{ACT, BASE, HANDOFF, SNAPSHOT};
use crate::snapshot::{is_sensitive, parse_snapshot};

/// How many tabs one caller may hold, and how many the host keeps at all.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub per_owner: usize,
    pub total: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_owner: 8,
            total: 32,
        }
    }
}

/// How the host makes a page for a tab: an `http(s)` address already checked,
/// and what the caller said it is for. A refusal is the host's words.
pub type Pages = Rc<dyn Fn(&str, &BrowserCall) -> Result<Rc<dyn Page>, String>>;

/// One ref a snapshot handed out: what acting on it means, and whether it is
/// the person's to touch.
#[derive(Clone, Debug)]
struct Held {
    name: String,
    role: String,
    sensitive: bool,
    generation: u64,
    /// The page's own ref (`e12`), which is what its script acts on: the ref
    /// a caller holds carries the generation (`e12@3`) and never reaches the
    /// page.
    page_ref: String,
}

/// A ref as a caller reads it: the page's own (`e12`) and the generation it
/// was handed out in (`e12@3`).
fn ref_at(page_ref: &str, generation: u64) -> String {
    format!("{page_ref}@{generation}")
}

/// Whether a string is shaped like one of this registry's refs (`e12` or
/// `e12@3`), rather than a landmark name such as `main`.
fn ref_shaped(value: &str) -> bool {
    let (page_ref, generation) = match value.split_once('@') {
        Some((page_ref, generation)) => (page_ref, Some(generation)),
        None => (value, None),
    };
    let Some(number) = page_ref.strip_prefix('e') else {
        return false;
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match generation {
        Some(generation) => {
            !generation.is_empty() && generation.bytes().all(|b| b.is_ascii_digit())
        }
        None => true,
    }
}

/// The generation a ref names, when it is shaped like one of this registry's.
fn generation_of(reference: &str) -> Option<u64> {
    let (page_ref, generation) = reference.rsplit_once('@')?;
    if page_ref.is_empty() || !page_ref.starts_with('e') {
        return None;
    }
    generation.parse().ok()
}

struct Tab {
    page: Rc<dyn Page>,
    owner: String,
    title: Option<String>,
    /// The last address the tab was sent to (the page's own `url` may lag it).
    url: String,
    /// Bumped when the page's document was replaced (a navigation, a reload,
    /// a frame's document swap); a ref of an older generation is stale.
    generation: u64,
    refs: BTreeMap<String, Held>,
    /// The page's own ref (`e12`) to the caller's (`e12@3`), so a snapshot
    /// keeps the ref a node already has.
    by_page: BTreeMap<String, String>,
    /// The page's own generation (`window.__zeronBrowser.generation`) the refs
    /// were read at.
    page_generation: u64,
    taken_over: bool,
    visible: bool,
    last_used: u64,
    /// Its own queue: held for the length of one call on this tab.
    queue: Rc<tokio::sync::Mutex<()>>,
}

/// A login request waiting for the person's approval. It names only
/// metadata; the value arrives later in a dedicated host-only handoff.
#[derive(Clone)]
struct PendingLogin {
    request: BrowserLoginRequest,
    page_ref: String,
}

struct State {
    tabs: BTreeMap<String, Tab>,
    pending: BTreeMap<String, PendingLogin>,
    /// Nonces already spent, with the expiry after which they may be pruned.
    consumed_nonces: BTreeMap<String, u64>,
    next: u64,
}

/// A registry of pages, by the caller (a chat) that opened them.
pub struct Registry {
    limits: Limits,
    pages: Pages,
    state: RefCell<State>,
}

impl Registry {
    pub fn new(pages: Pages, limits: Limits) -> Self {
        Self {
            limits,
            pages,
            state: RefCell::new(State {
                tabs: BTreeMap::new(),
                pending: BTreeMap::new(),
                consumed_nonces: BTreeMap::new(),
                next: 0,
            }),
        }
    }

    /// The tab a call means: the one it names (its registry id, or the page's
    /// own id such as `panel-browser-1`), else the caller's showing tab, else
    /// the caller's last used, else the window's showing/last used tab. Any
    /// tab in the window may be named by any chat.
    pub fn resolve(&self, owner: &str, named: Option<&str>) -> Result<String, BrowserError> {
        let state = self.state.borrow();
        match named.map(str::trim).filter(|tab| !tab.is_empty()) {
            Some(tab) => {
                if state.tabs.contains_key(tab) {
                    return Ok(tab.to_owned());
                }
                // (A caller may name the page id a viewer shows rather than
                // the registry's `tab-N`; both name the same tab.)
                if let Some((id, _)) = state
                    .tabs
                    .iter()
                    .find(|(_, held)| held.page.id() == tab)
                {
                    return Ok(id.clone());
                }
                Err(BrowserError::NoSuchTab {
                    tab: tab.to_owned(),
                })
            }
            None => {
                let pick = |owned: bool| {
                    state
                        .tabs
                        .iter()
                        .filter(move |(_, tab)| !owned || tab.owner == owner)
                        .max_by_key(|(id, tab)| (tab.visible, tab.last_used, (*id).clone()))
                        .map(|(id, _)| id.to_string())
                };
                pick(true).or_else(|| pick(false)).ok_or_else(|| {
                    BrowserError::NoSuchTab {
                        tab: "current".into(),
                    }
                })
            }
        }
    }

    fn info_of(tab: &Tab) -> TabInfo {
        TabInfo {
            id: String::new(),
            web: Some(tab.page.id()).filter(|web| !web.is_empty()),
            owner: tab.owner.clone(),
            title: tab.title.clone(),
            url: if tab.url.is_empty() { tab.page.url() } else { tab.url.clone() },
            page_title: tab.page.title(),
            loading: tab.page.loading(),
            taken_over: tab.taken_over,
            visible: tab.visible,
        }
    }

    /// The tabs one caller holds, in the order they were opened.
    pub fn tabs(&self, owner: &str) -> Vec<TabInfo> {
        let state = self.state.borrow();
        state
            .tabs
            .iter()
            .filter(|(_, tab)| tab.owner == owner)
            .map(|(id, tab)| {
                let mut info = Self::info_of(tab);
                info.id = id.clone();
                info
            })
            .collect()
    }

    /// Every tab the host holds (the app's panel and a chat's `list` read this).
    pub fn all(&self) -> Vec<TabInfo> {
        let state = self.state.borrow();
        state
            .tabs
            .iter()
            .map(|(id, tab)| {
                let mut info = Self::info_of(tab);
                info.id = id.clone();
                info
            })
            .collect()
    }

    /// One tab's page, by id: any tab in the window is reachable by any chat.
    pub fn page_of(&self, _owner: &str, id: &str) -> Option<Rc<dyn Page>> {
        self.state
            .borrow()
            .tabs
            .get(id)
            .map(|tab| tab.page.clone())
    }

    /// Track a page the app already holds under `owner` (a tab the person
    /// opened, not one this registry made). The page's own id is the key:
    /// following it again keeps the tab and its refs.
    pub fn follow_page(&self, owner: &str, page: Rc<dyn Page>) -> String {
        let web_id = page.id();
        let mut state = self.state.borrow_mut();
        if !web_id.is_empty()
            && let Some((id, _)) = state
                .tabs
                .iter()
                .find(|(_, tab)| tab.page.id() == web_id)
        {
            return id.clone();
        }
        state.next += 1;
        let id = format!("tab-{}", state.next);
        let url = page.url();
        let tab = Tab {
            page,
            owner: owner.to_owned(),
            title: None,
            url,
            generation: 1,
            refs: BTreeMap::new(),
            by_page: BTreeMap::new(),
            page_generation: 0,
            taken_over: false,
            visible: false,
            last_used: now(),
            queue: Rc::new(tokio::sync::Mutex::new(())),
        };
        state.tabs.insert(id.clone(), tab);
        id
    }

    /// A page the app no longer holds (the person closed its tab): forget the
    /// tab without closing a page that is already going or gone.
    pub fn forget_page(&self, web_id: &str) -> bool {
        let mut state = self.state.borrow_mut();
        let id = state
            .tabs
            .iter()
            .find(|(_, tab)| tab.page.id() == web_id)
            .map(|(id, _)| id.clone());
        match id {
            Some(id) => {
                state.tabs.remove(&id);
                true
            }
            None => false,
        }
    }

    /// A tab whose page was replaced under a caller (a navigation): its refs
    /// are retired, and the next call with one is told to take a new one.
    pub fn changed(&self, id: &str) {
        self.moved(id, None);
    }

    /// A tab whose page navigated, with the address the navigation itself
    /// named: the address is current even where the host's published page
    /// state is a frame behind the event.
    pub fn navigated(&self, id: &str, url: &str) {
        self.moved(id, Some(url));
    }

    fn moved(&self, id: &str, url: Option<&str>) {
        // (The refs stay, one generation behind: a call naming one is told it
        // is stale, not that it never existed.)
        let mut state = self.state.borrow_mut();
        state
            .pending
            .retain(|_, p| p.request.tab_id != id && !p.request.tab_id.is_empty());
        if let Some(tab) = state.tabs.get_mut(id) {
            tab.generation += 1;
            // (The page may have gone somewhere this chat never sent it: a
            // link followed in the page itself. Its own controller reports
            // that here, and the tab reads where it is rather than keeping
            // the address it was last sent to — issue #534.)
            let url = url
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| tab.page.url());
            if !url.is_empty() {
                tab.url = url;
            }
        }
    }

    /// The person is using the tab: calls that act on its page are refused
    /// until they hand it back.
    pub fn take_over(&self, id: &str) {
        let mut state = self.state.borrow_mut();
        state.pending.retain(|_, p| p.request.tab_id != id);
        if let Some(tab) = state.tabs.get_mut(id) {
            tab.taken_over = true;
            tab.url = tab.page.url();
        }
    }

    /// The person let go: a caller may act on it again, with a new snapshot.
    pub fn release(&self, id: &str) {
        // (Letting go is not the page moving: the refs of the page the person
        // used are the ones that act again.)
        if let Some(tab) = self.state.borrow_mut().tabs.get_mut(id) {
            tab.taken_over = false;
            tab.url = tab.page.url();
        }
    }

    /// Whether the app's panel is showing the tab (a person can watch it).
    pub fn set_visible(&self, id: &str, visible: bool) {
        if let Some(tab) = self.state.borrow_mut().tabs.get_mut(id) {
            tab.visible = visible;
        }
    }

    /// The person closed the tab in the app: its page goes, and any call
    /// naming it from now on is told there is no such tab.
    pub fn closed_by_person(&self, id: &str) {
        let mut state = self.state.borrow_mut();
        state.pending.retain(|_, p| p.request.tab_id != id);
        let tab = state.tabs.remove(id);
        drop(state);
        if let Some(tab) = tab {
            tab.page.close();
        }
    }

    /// The whole of what a caller may ask, dispatched to its tab.
    pub async fn call(&self, owner: &str, call: BrowserCall) -> Result<BrowserReply, BrowserError> {
        let action = call.verb();
        match action.as_str() {
            "list" => {
                return Ok(BrowserReply {
                    action,
                    tabs: self.all(),
                    ..Default::default()
                });
            }
            "open" => return self.open(owner, &call, &action).await,
            "goal" => {
                return Err(BrowserError::Refused {
                    why: "`goal` is the engine's Decision Model fast loop; the host only runs the manual verbs"
                        .into(),
                });
            }
            _ if !ACTIONS.contains(&action.as_str()) => {
                return Err(BrowserError::Refused {
                    why: format!(
                        "`{action}` is not a browser action (one of: {})",
                        ACTIONS.join(", ")
                    ),
                });
            }
            _ => {}
        }
        if action == "login" || action == "autofill" {
            let request = self.request_login(owner, &call)?;
            return Ok(BrowserReply {
                action,
                tab: self.info(&request.tab_id),
                login: Some(request),
                said: Some(
                    "Waiting for the person to approve the Vault fill in the trusted screen."
                        .into(),
                ),
                ..Default::default()
            });
        }
        let id = self.resolve(owner, call.tab.as_deref())?;
        // The tab's queue, cloned out so the table's borrow ends before the
        // await: another tab's call takes its own and never waits on this one.
        let queue = match self.state.borrow().tabs.get(&id) {
            Some(tab) => tab.queue.clone(),
            None => {
                return Err(BrowserError::NoSuchTab {
                    tab: id,
                });
            }
        };
        let _turn = queue.lock().await;
        // (A tab closed while this call waited for its turn is gone.)
        if !self.state.borrow().tabs.contains_key(&id) {
            return Err(BrowserError::NoSuchTab { tab: id });
        }
        match action.as_str() {
            "close" => self.close(&id, &action),
            "navigate" => self.navigate(&id, &call, &action).await,
            "snapshot" => self.snapshot(&id, &call, &action).await,
            "click" | "fill" | "press" | "scroll" => self.act(&id, &call, &action).await,
            "wait" => self.wait(&id, &call, &action).await,
            "back" | "forward" | "reload" => self.go(&id, &call, &action).await,
            "screenshot" => self.screenshot(&id, &call, &action),
            _ => self.status(&id, &action),
        }
    }

    async fn open(
        &self,
        owner: &str,
        call: &BrowserCall,
        action: &str,
    ) -> Result<BrowserReply, BrowserError> {
        let url = call
            .url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .ok_or_else(|| BrowserError::Refused {
                why: "`open` needs a `url`".into(),
            })?;
        let (held, total) = {
            let state = self.state.borrow();
            (
                state.tabs.values().filter(|tab| tab.owner == owner).count(),
                state.tabs.len(),
            )
        };
        if held >= self.limits.per_owner {
            return Err(BrowserError::Refused {
                why: format!(
                    "this chat holds {} tabs already (the limit): close one before opening another",
                    self.limits.per_owner
                ),
            });
        }
        if total >= self.limits.total {
            // (Another chat's least recently used tab, one nobody took over,
            // gives its place up: the host is a window, not a tab farm.)
            let idle = self
                .state
                .borrow()
                .tabs
                .iter()
                .filter(|(_, tab)| tab.owner != owner && tab.owner != PERSON && !tab.taken_over)
                .min_by_key(|(_, tab)| tab.last_used)
                .map(|(id, _)| id.to_string());
            match idle {
                Some(idle) => self.closed_by_person(&idle),
                None => {
                    return Err(BrowserError::Refused {
                        why: format!("this host holds {} tabs, none of them idle", self.limits.total),
                    });
                }
            }
        }
        let page = (self.pages)(owner, call).map_err(|why| BrowserError::Refused { why })?;
        page.navigate(url)
            .map_err(|why| BrowserError::Refused { why })?;
        let mut state = self.state.borrow_mut();
        state.next += 1;
        let id = format!("tab-{}", state.next);
        let tab = Tab {
            page,
            owner: owner.to_owned(),
            title: call.title.clone(),
            url: url.to_owned(),
            generation: 1,
            refs: BTreeMap::new(),
            by_page: BTreeMap::new(),
            page_generation: 0,
            taken_over: false,
            visible: true,
            last_used: now(),
            queue: Rc::new(tokio::sync::Mutex::new(())),
        };
        let mut info = Self::info_of(&tab);
        info.id = id.clone();
        state.tabs.insert(id, tab);
        drop(state);
        Ok(BrowserReply {
            action: action.to_owned(),
            tabs: self.all(),
            tab: Some(info),
            said: Some(format!("opened {url}")),
            ..Default::default()
        })
    }

    fn touch(&self, id: &str) {
        if let Some(tab) = self.state.borrow_mut().tabs.get_mut(id) {
            tab.last_used = now();
        }
    }

    fn close(&self, id: &str, action: &str) -> Result<BrowserReply, BrowserError> {
        let removed = self.state.borrow_mut().tabs.remove(id);
        match removed {
            Some(tab) => {
                tab.page.close();
                Ok(BrowserReply {
                    action: action.to_owned(),
                    said: Some(format!("closed {}", if tab.url.is_empty() { id } else { &tab.url })),
                    ..Default::default()
                })
            }
            None => Err(BrowserError::NoSuchTab { tab: id.to_owned() }),
        }
    }

    async fn navigate(
        &self,
        id: &str,
        call: &BrowserCall,
        action: &str,
    ) -> Result<BrowserReply, BrowserError> {
        let url = call
            .url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .ok_or_else(|| BrowserError::Refused {
                why: "`navigate` needs a `url`".into(),
            })?;
        self.check_page(id)?;
        let page = self.page(id)?;
        page.navigate(url)
            .map_err(|why| BrowserError::Refused { why })?;
        self.changed(id);
        if let Some(tab) = self.state.borrow_mut().tabs.get_mut(id) {
            tab.url = url.to_owned();
        }
        page.settle(Duration::from_secs(5)).await;
        let snapshot = if call.include_snapshot.unwrap_or(false) {
            Some(self.take_snapshot(id, call).await?)
        } else {
            None
        };
        self.touch(id);
        Ok(BrowserReply {
            action: action.to_owned(),
            tab: self.info(id),
            snapshot,
            changed: true,
            said: Some(format!("went to {url}")),
            ..Default::default()
        })
    }

    async fn snapshot(
        &self,
        id: &str,
        call: &BrowserCall,
        action: &str,
    ) -> Result<BrowserReply, BrowserError> {
        let snapshot = self.take_snapshot(id, call).await?;
        self.touch(id);
        Ok(BrowserReply {
            action: action.to_owned(),
            tab: self.info(id),
            snapshot: Some(snapshot),
            said: Some("took a snapshot".into()),
            ..Default::default()
        })
    }

    /// Read the page and keep its refs for the tab. The caller holds the
    /// tab's queue; this is the same read `snapshot` and `includeSnapshot`
    /// make.
    async fn take_snapshot(&self, id: &str, call: &BrowserCall) -> Result<Snapshot, BrowserError> {
        self.check_page(id)?;
        let script = self.snapshot_script(id, call)?;
        let page = self.page(id)?;
        page.evaluate(BASE)
            .await
            .map_err(|why| BrowserError::Refused { why })?;
        let answer = page
            .evaluate(&script)
            .await
            .map_err(|why| BrowserError::Refused { why })?;
        self.read(id, &answer)
    }

    /// A snapshot's script with its filters quoted as JSON. `scope` may name a
    /// ref (checked against the live snapshot and resolved to the page's own
    /// ref) or a landmark name; nothing a caller says becomes script text.
    fn snapshot_script(&self, id: &str, call: &BrowserCall) -> Result<String, BrowserError> {
        let quoted = |value: Option<&str>| match value {
            Some(value) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into()),
            None => "null".into(),
        };
        let scope = call
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|scope| !scope.is_empty());
        let page_scope = match scope {
            Some(scope) if ref_shaped(scope) => Some(self.held(id, scope)?.page_ref),
            Some(scope) => Some(scope.to_owned()),
            None => None,
        };
        Ok(SNAPSHOT
            .replace("%SCOPE%", &quoted(page_scope.as_deref()))
            .replace("%ROLE%", &quoted(call.role.as_deref()))
            .replace("%NAME_CONTAINS%", &quoted(call.name_contains.as_deref())))
    }

    /// Read an answer into a snapshot and keep its refs for the tab.
    fn read(&self, id: &str, answer: &str) -> Result<Snapshot, BrowserError> {
        let snapshot = parse_snapshot(id, answer).map_err(|why| BrowserError::Refused { why })?;
        let mut state = self.state.borrow_mut();
        let Some(tab) = state.tabs.get_mut(id) else {
            return Err(BrowserError::NoSuchTab { tab: id.to_owned() });
        };
        // (The page's own generation moved: its document was replaced, so
        // every ref of the old one is stale. The first read only adopts the
        // generation the page already had.)
        if tab.page_generation != 0 && snapshot.page_generation != tab.page_generation {
            tab.generation += 1;
        }
        let generation = tab.generation;
        tab.page_generation = snapshot.page_generation;
        // (A page's own latest word on where it is: a snapshot is read from
        // the page, so its address is the page's, not the one this chat last
        // sent it to — issue #534.)
        if !snapshot.url.is_empty() {
            tab.url = snapshot.url.clone();
        }
        // (A ref already handed out for a generation older than this one is
        // not reused: it is stale until a new snapshot gives it a new name.)
        let old: Vec<String> = tab
            .refs
            .iter()
            .filter(|(_, held)| held.generation != generation)
            .map(|(reference, _)| reference.clone())
            .collect();
        for reference in old {
            tab.refs.remove(&reference);
        }
        tab.by_page
            .retain(|_, reference| tab.refs.contains_key(reference));
        let mut snapshot = snapshot;
        for node in &mut snapshot.nodes {
            let page_ref = std::mem::take(&mut node.reference);
            let existing = tab
                .by_page
                .get(&page_ref)
                .filter(|reference| tab.refs.contains_key(*reference))
                .cloned();
            let reference = match existing {
                Some(reference) => reference,
                None => {
                    let reference = ref_at(&page_ref, generation);
                    tab.by_page.insert(page_ref.clone(), reference.clone());
                    tab.refs.insert(
                        reference.clone(),
                        Held {
                            name: node.name.clone(),
                            role: node.role.clone(),
                            sensitive: is_sensitive(node),
                            generation,
                            page_ref,
                        },
                    );
                    reference
                }
            };
            // (The node the ref names is still there; this snapshot is the
            // words a later act checks it against.)
            if let Some(held) = tab.refs.get_mut(&reference) {
                held.name = node.name.clone();
                held.role = node.role.clone();
                held.sensitive = is_sensitive(node);
            }
            node.reference = reference;
        }
        snapshot.generation = generation;
        Ok(snapshot)
    }

    fn page(&self, id: &str) -> Result<Rc<dyn Page>, BrowserError> {
        self.state
            .borrow()
            .tabs
            .get(id)
            .map(|tab| tab.page.clone())
            .ok_or_else(|| BrowserError::NoSuchTab { tab: id.to_owned() })
    }

    fn check_page(&self, id: &str) -> Result<(), BrowserError> {
        let state = self.state.borrow();
        let Some(tab) = state.tabs.get(id) else {
            return Err(BrowserError::NoSuchTab { tab: id.to_owned() });
        };
        if tab.taken_over {
            return Err(BrowserError::TakenOver { tab: id.to_owned() });
        }
        Ok(())
    }

    fn info(&self, id: &str) -> Option<TabInfo> {
        self.state.borrow().tabs.get(id).map(|tab| {
            let mut info = Self::info_of(tab);
            info.id = id.to_owned();
            info
        })
    }

    /// The ref a call names, checked against the tab's live snapshot.
    fn held(&self, id: &str, reference: &str) -> Result<Held, BrowserError> {
        let state = self.state.borrow();
        let Some(tab) = state.tabs.get(id) else {
            return Err(BrowserError::NoSuchTab { tab: id.to_owned() });
        };
        match tab.refs.get(reference) {
            Some(held) if held.generation == tab.generation => Ok(held.clone()),
            Some(_) => Err(BrowserError::StaleRef {
                reference: reference.to_owned(),
                cause: StaleCause::DocumentChanged,
                current_generation: tab.generation,
            }),
            // (A ref whose generation is not this one names no node, whether
            // or not the page reused its number: it is stale, not unknown.)
            None if generation_of(reference)
                .is_some_and(|generation| generation != tab.generation) =>
            {
                Err(BrowserError::StaleRef {
                    reference: reference.to_owned(),
                    cause: StaleCause::DocumentChanged,
                    current_generation: tab.generation,
                })
            }
            None => Err(BrowserError::UnknownRef {
                reference: reference.to_owned(),
            }),
        }
    }

    /// An act's script: each argument quoted as JSON, never pasted as text.
    ///
    /// `page_generation` is the generation the act's refs were read at
    /// (`Some`), or `None` for an act that names no ref (`text`, `settled`):
    /// the script treats an armed `null` as unarmed, so a poll never goes
    /// stale on a generation it never used.
    fn act_script(call: &BrowserCall, page_generation: Option<u64>) -> String {
        let quoted = |value: Option<&str>| match value {
            Some(value) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into()),
            None => "null".into(),
        };
        let number = |value: Option<u32>, default: u32| value.unwrap_or(default).to_string();
        let armed = match page_generation {
            Some(generation) => generation.to_string(),
            None => "null".to_owned(),
        };
        ACT.replace("%GENERATION%", &armed)
            .replace("%ACTION%", &quoted(Some(&call.verb())))
            .replace("%REF%", &quoted(call.reference()))
            .replace("%TEXT%", &quoted(call.text.as_deref()))
            .replace("%KEY%", &quoted(call.key.as_deref()))
            .replace("%DIRECTION%", &quoted(call.direction.as_deref()))
            .replace(
                "%CLEAR%",
                if call.clear.unwrap_or(true) {
                    "true"
                } else {
                    "false"
                },
            )
            .replace("%TIMES%", &number(call.times, 3))
            .replace("%AMOUNT%", &number(call.amount, 400))
    }

    async fn act(
        &self,
        id: &str,
        call: &BrowserCall,
        action: &str,
    ) -> Result<BrowserReply, BrowserError> {
        self.check_page(id)?;
        let reference = call.reference().map(str::to_owned);
        let held = match &reference {
            Some(reference) => Some(self.held(id, reference)?),
            None if action == "press" => None,
            None => {
                return Err(BrowserError::Refused {
                    why: format!("`{action}` acts on an element: name its `ref` from a snapshot"),
                });
            }
        };
        if let Some(held) = &held {
            // A person's field is a person's: nothing typed into it, nothing
            // clicked in it, on a model's word.
            if held.sensitive {
                return Err(BrowserError::Sensitive {
                    reference: reference.clone().unwrap_or_default(),
                    why: format!("{} {}", held.role, held.name).trim().to_owned(),
                });
            }
        }
        // The page generation the refs were read at: the script refuses an
        // act where the page's document was replaced since, so a ref of an
        // old document is stale even before the registry hears of it.
        let page_generation = self.page_generation(id);
        // (What the script acts on is the page's own ref, never the
        // generation-qualified one a caller holds.)
        let page_call = match &held {
            Some(held) => BrowserCall {
                ref_id: Some(held.page_ref.clone()),
                ..call.clone()
            },
            None => call.clone(),
        };
        let page = self.page(id)?;
        page.evaluate(BASE)
            .await
            .map_err(|why| BrowserError::Refused { why })?;
        let answer = page
            .evaluate(&Self::act_script(&page_call, Some(page_generation)))
            .await
            .map_err(|why| BrowserError::Refused { why })?;
        let result: serde_json::Value =
            serde_json::from_str(&answer).unwrap_or(serde_json::Value::Null);
        if result.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
            let why = result
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("the page refused the action")
                .to_owned();
            // (The page says why the ref no longer names its node: the
            // document was replaced, the node left, or the node changed. Only
            // a replaced document retires every ref; a node that left retires
            // its own.)
            if let Some(cause) = result.get("stale").and_then(serde_json::Value::as_str) {
                let page_generation = result
                    .get("generation")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                let cause = match cause {
                    "node-gone" => StaleCause::NodeRemoved,
                    "node-changed" => StaleCause::NodeChanged,
                    _ => StaleCause::DocumentChanged,
                };
                let reference = reference.unwrap_or_default();
                match cause {
                    StaleCause::DocumentChanged => self.document_moved(id, page_generation),
                    StaleCause::NodeRemoved => self.forget_ref(id, &reference),
                    StaleCause::NodeChanged => {}
                }
                return Err(BrowserError::StaleRef {
                    reference,
                    cause,
                    current_generation: self.generation(id),
                });
            }
            return Err(BrowserError::Refused { why });
        }
        // (A click that navigated, or a press that submitted, may have moved
        // the page: the answer says so, and a fresh snapshot can show it. The
        // refs are not retired for that — a node still there still has its
        // ref, and the next act checks it.)
        let changed = result
            .get("changed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let snapshot = if call.include_snapshot.unwrap_or(false) {
            Some(self.take_snapshot(id, call).await?)
        } else {
            None
        };
        self.touch(id);
        let said = result
            .get("said")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| action.to_owned());
        // (The page names its own ref (`e2`); the caller named the one its
        // snapshot gave (`e2@3`), and the answer speaks the caller's words.)
        let said = match (&held, reference.as_deref()) {
            (Some(held), Some(reference)) => said.replace(&held.page_ref, reference),
            _ => said,
        };
        Ok(BrowserReply {
            action: action.to_owned(),
            tab: self.info(id),
            snapshot,
            said: Some(said),
            changed,
            ..Default::default()
        })
    }

    async fn wait(
        &self,
        id: &str,
        call: &BrowserCall,
        action: &str,
    ) -> Result<BrowserReply, BrowserError> {
        self.check_page(id)?;
        let page = self.page(id)?;
        let until = Instant::now() + Duration::from_millis(call.wait_ms().min(MAX_WAIT_MS));
        let text = call
            .text_as
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let reference = call.reference().map(str::to_owned);
        // (A ref of an older generation can never appear: saying it is stale
        // is a better answer than waiting out the clock. A ref this snapshot
        // does not hold yet is still something to wait for.)
        if let Some(reference) = &reference
            && let Err(error @ BrowserError::StaleRef { .. }) = self.held(id, reference)
        {
            return Err(error);
        }
        let mut polls = 0;
        let found;
        loop {
            polls += 1;
            let found_now = match (&text, &reference) {
                (Some(text), _) => {
                    let script = Self::act_script(
                        &BrowserCall {
                            action: "text".into(),
                            text: Some(text.clone()),
                            ..Default::default()
                        },
                        None,
                    );
                    page.evaluate(&script)
                        .await
                        .ok()
                        .and_then(|answer| found_in(&answer))
                        .unwrap_or(false)
                }
                (None, Some(reference)) => self
                    .state
                    .borrow()
                    .tabs
                    .get(id)
                    .is_some_and(|tab| tab.refs.contains_key(reference)),
                _ => {
                    let script = Self::act_script(
                        &BrowserCall {
                            action: "settled".into(),
                            ..Default::default()
                        },
                        None,
                    );
                    page.evaluate(&script)
                        .await
                        .ok()
                        .and_then(|answer| found_in(&answer))
                        .unwrap_or(false)
                }
            };
            if found_now || Instant::now() >= until {
                found = found_now;
                break;
            }
            page.pause(Duration::from_millis(150)).await;
        }
        self.touch(id);
        let said = match (&text, &reference, found) {
            (_, _, false) => format!("waited {} ms, and it did not come", call.wait_ms()),
            (Some(text), _, true) => format!("`{text}` appeared ({polls} polls)"),
            (None, Some(reference), true) => {
                format!("`{reference}` is in the page ({polls} polls)")
            }
            (None, None, true) => format!("the page settled ({polls} polls)"),
        };
        Ok(BrowserReply {
            action: action.to_owned(),
            tab: self.info(id),
            said: Some(said),
            ..Default::default()
        })
    }

    async fn go(
        &self,
        id: &str,
        call: &BrowserCall,
        action: &str,
    ) -> Result<BrowserReply, BrowserError> {
        self.check_page(id)?;
        let page = self.page(id)?;
        match action {
            "back" => page.back(),
            "forward" => page.forward(),
            _ => page.reload(),
        }
        .map_err(|why| BrowserError::Refused { why })?;
        self.changed(id);
        let snapshot = if call.include_snapshot.unwrap_or(false) {
            Some(self.take_snapshot(id, call).await?)
        } else {
            None
        };
        self.touch(id);
        Ok(BrowserReply {
            action: action.to_owned(),
            tab: self.info(id),
            snapshot,
            changed: true,
            said: Some(match action {
                "back" => "went back".to_owned(),
                "forward" => "went forward".to_owned(),
                _ => "reloaded".to_owned(),
            }),
            ..Default::default()
        })
    }

    fn screenshot(
        &self,
        id: &str,
        call: &BrowserCall,
        action: &str,
    ) -> Result<BrowserReply, BrowserError> {
        self.check_page(id)?;
        let page = self.page(id)?;
        let (png, width, height) = page
            .screenshot(call.max_side.unwrap_or(1280))
            .map_err(|why| BrowserError::Refused { why })?;
        Ok(BrowserReply {
            action: action.to_owned(),
            tab: self.info(id),
            png: Some(png),
            width: Some(width),
            height: Some(height),
            said: Some("took a picture of the page".into()),
            ..Default::default()
        })
    }

    /// The page's own generation the tab's refs were read at.
    fn page_generation(&self, id: &str) -> u64 {
        self.state
            .borrow()
            .tabs
            .get(id)
            .map_or(0, |tab| tab.page_generation)
    }

    /// The tab's live ref generation (the one a new snapshot's refs carry).
    fn generation(&self, id: &str) -> u64 {
        self.state
            .borrow()
            .tabs
            .get(id)
            .map_or(0, |tab| tab.generation)
    }

    /// The page's own document moved on: every ref of the old one is stale,
    /// and the live generation names the new one.
    fn document_moved(&self, id: &str, page_generation: u64) {
        if let Some(tab) = self.state.borrow_mut().tabs.get_mut(id)
            && page_generation != 0
            && page_generation != tab.page_generation
        {
            tab.page_generation = page_generation;
            tab.generation += 1;
        }
    }

    /// A node that left the page: only its own ref is gone.
    fn forget_ref(&self, id: &str, reference: &str) {
        if let Some(tab) = self.state.borrow_mut().tabs.get_mut(id) {
            if let Some(held) = tab.refs.remove(reference) {
                tab.by_page.remove(&held.page_ref);
            }
        }
    }

    fn status(&self, id: &str, action: &str) -> Result<BrowserReply, BrowserError> {
        let info = self
            .info(id)
            .ok_or_else(|| BrowserError::NoSuchTab { tab: id.to_owned() })?;
        Ok(BrowserReply {
            action: action.to_owned(),
            tab: Some(info),
            ..Default::default()
        })
    }
}

impl Registry {
    /// Ask for the person's approval to fill one login field from the Vault.
    /// The reply is metadata only: origin, service, field and the target
    /// generation. It never names or carries a secret.
    pub fn request_login(
        &self,
        owner: &str,
        call: &BrowserCall,
    ) -> Result<BrowserLoginRequest, BrowserError> {
        let id = self.resolve(owner, call.tab.as_deref())?;
        let reference = call
            .reference()
            .ok_or_else(|| BrowserError::Refused {
                why: "a login request names the field ref from a snapshot".into(),
            })?;
        let service = call
            .service
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
            .ok_or_else(|| BrowserError::Refused {
                why: "a login request names the service it is for".into(),
            })?;
        let field_kind = match call
            .field_kind
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .unwrap_or("password")
        {
            "password" => "password",
            "username" => "username",
            "email" => "email",
            "one-time-code" => "one-time-code",
            other => {
                return Err(BrowserError::Refused {
                    why: format!("`{other}` is not a login field kind"),
                });
            }
        };
        let request_id = {
            let mut state = self.state.borrow_mut();
            state.next += 1;
            format!("login-{}", state.next)
        };
        let state = self.state.borrow();
        let tab = state
            .tabs
            .get(&id)
            .ok_or_else(|| BrowserError::NoSuchTab { tab: id.clone() })?;
        if tab.taken_over {
            return Err(BrowserError::TakenOver { tab: id });
        }
        let held = tab
            .refs
            .get(reference)
            .ok_or_else(|| BrowserError::UnknownRef {
                reference: reference.to_owned(),
            })?;
        if held.generation != tab.generation {
            return Err(BrowserError::StaleRef {
                reference: reference.to_owned(),
                cause: StaleCause::DocumentChanged,
                current_generation: tab.generation,
            });
        }
        if field_kind == "password" && !held.sensitive {
            return Err(BrowserError::Refused {
                why: "the approved field is not a password or one-time-code field".into(),
            });
        }
        let page_url = tab.page.url();
        let url = if page_url.is_empty() { &tab.url } else { &page_url };
        let origin = origin_of(url).ok_or_else(|| BrowserError::Refused {
            why: "the page has no secure origin for a Vault fill".into(),
        })?;
        let now_ms = now() as i64;
        let request = BrowserLoginRequest {
            request_id,
            tab_id: id.clone(),
            generation: tab.generation,
            origin,
            service: service.to_owned(),
            target_ref: ref_at(&held.page_ref, tab.generation),
            field_kind: field_kind.to_owned(),
            accounts: Vec::new(),
            expires_at: now_ms + HANDOFF_TTL_MS,
        };
        let page_ref = held.page_ref.clone();
        drop(state);
        self.state.borrow_mut().pending.insert(
            request.request_id.clone(),
            PendingLogin {
                request: request.clone(),
                page_ref,
            },
        );
        Ok(request)
    }

    /// Deliver a person-approved one-time handoff into its target field.
    ///
    /// Every binding is re-checked at delivery: owner, request, tab,
    /// generation, origin, field kind and ref, expiry and nonce. The value is
    /// passed only into the fixed [`HANDOFF`] script and is never returned;
    /// the answer is only `Succeeded` or `Cancelled`, and the nonce and
    /// request are spent.
    pub async fn apply_handoff(
        &self,
        owner: &str,
        handoff: BrowserSecretHandoff,
    ) -> Result<BrowserHandoffOutcome, BrowserError> {
        let refused = || BrowserError::Refused {
            why: "the Vault fill request is no longer valid".into(),
        };
        let now_ms = now() as i64;
        if handoff.nonce.is_empty()
            || handoff.value.is_empty()
            || handoff.value.len() > 4096
            || handoff.expires_at <= now_ms
            || handoff.expires_at > now_ms + HANDOFF_TTL_MS
        {
            return Err(refused());
        }
        // Match and spend the pending request once (one request, one fill).
        let (page_ref, tab_id, page_generation, queue) = {
            let mut state = self.state.borrow_mut();
            state.consumed_nonces.retain(|_, exp| *exp as i64 >= now_ms);
            if state.consumed_nonces.contains_key(&handoff.nonce) {
                return Err(refused());
            }
            let Some(pending) = state.pending.get(&handoff.request_id).cloned() else {
                return Err(refused());
            };
            let r = &pending.request;
            if r.expires_at <= now_ms
                || r.tab_id != handoff.tab_id
                || r.generation != handoff.generation
                || r.origin != handoff.origin
                || r.target_ref != handoff.target_ref
                || r.field_kind != handoff.field_kind
            {
                return Err(refused());
            }
            let Some(tab) = state.tabs.get(&handoff.tab_id) else {
                return Err(refused());
            };
            if tab.owner != owner
                || tab.taken_over
                || tab.generation != handoff.generation
            {
                return Err(refused());
            }
            let current = if tab.page.url().is_empty() {
                tab.url.clone()
            } else {
                tab.page.url()
            };
            if origin_of(&current).as_deref() != Some(handoff.origin.as_str()) {
                return Err(refused());
            }
            // The row keeps the page's own generation the ref was read at.
            let page_generation = tab.page_generation;
            let queue = tab.queue.clone();
            state.pending.remove(&handoff.request_id);
            (pending.page_ref, r.tab_id.clone(), page_generation, queue)
        };
        let _guard = queue.lock().await;
        // Re-check after waiting on the tab's queue.
        {
            let state = self.state.borrow();
            let Some(tab) = state.tabs.get(&tab_id) else {
                return Ok(BrowserHandoffOutcome::Cancelled);
            };
            if tab.taken_over
                || tab.generation != handoff.generation
                || tab.page_generation != page_generation
            {
                return Ok(BrowserHandoffOutcome::Cancelled);
            }
            let current = if tab.page.url().is_empty() {
                tab.url.clone()
            } else {
                tab.page.url()
            };
            if origin_of(&current).as_deref() != Some(handoff.origin.as_str()) {
                return Ok(BrowserHandoffOutcome::Cancelled);
            }
        }
        let script = HANDOFF
            .replace("%GENERATION%", &page_generation.to_string())
            .replace(
                "%ORIGIN%",
                &serde_json::to_string(&handoff.origin).unwrap_or_default(),
            )
            .replace(
                "%REF%",
                &serde_json::to_string(&page_ref).unwrap_or_default(),
            )
            .replace(
                "%VALUE%",
                &serde_json::to_string(&handoff.value).unwrap_or_default(),
            );
        let page = {
            let state = self.state.borrow();
            match state.tabs.get(&tab_id) {
                Some(tab) if tab.owner == owner => tab.page.clone(),
                _ => return Ok(BrowserHandoffOutcome::Cancelled),
            }
        };
        let answer = page.handoff(&script).await;
        let filled = answer
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|v| v.get("ok").and_then(serde_json::Value::as_bool))
            .unwrap_or(false);
        // Spend the nonce whatever the page answered: one-time means once.
        self.state
            .borrow_mut()
            .consumed_nonces
            .insert(handoff.nonce, handoff.expires_at as u64);
        if !filled {
            return Ok(BrowserHandoffOutcome::Cancelled);
        }
        // The page must still be on the same origin and document generation
        // after the fill; if it moved, the handoff is invalidated and the app
        // is told it was cancelled (never a value).
        let still_there = {
            let mut state = self.state.borrow_mut();
            let ok = state.tabs.get(&tab_id).is_some_and(|tab| {
                let current = if tab.page.url().is_empty() {
                    tab.url.clone()
                } else {
                    tab.page.url()
                };
                tab.owner == owner
                    && !tab.taken_over
                    && tab.generation == handoff.generation
                    && tab.page_generation == page_generation
                    && origin_of(&current).as_deref() == Some(handoff.origin.as_str())
            });
            if ok {
                true
            } else {
                if let Some(tab) = state.tabs.get_mut(&tab_id) {
                    tab.generation = tab.generation.saturating_add(1);
                }
                false
            }
        };
        if still_there {
            Ok(BrowserHandoffOutcome::Succeeded)
        } else {
            Ok(BrowserHandoffOutcome::Cancelled)
        }
    }

    /// The window's own thread, running one call to its end (its scripts are
    /// `zgx::timer::sleep`s on the same executor, as the panel's are).
    pub fn call_blocking(
        &self,
        owner: &str,
        call: BrowserCall,
    ) -> Result<BrowserReply, BrowserError> {
        // (The window's thread runs the calls, so the future is a local one:
        // a runtime is made for it, dropped with the answer.)
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|err| BrowserError::Refused {
                why: format!("the window could not run the tab's call: {err}"),
            })?;
        runtime.block_on(self.call(owner, call))
    }

    /// A tab whose *page* moved on (`bot-<owner>-<n>` is its page id): its
    /// refs retire.
    pub fn changed_page(&self, web_id: &str) {
        if let Some(id) = self.id_of_page(web_id) {
            self.changed(&id);
        }
    }

    /// A page's navigation, as its own controller reported it: the refs
    /// retire and the tab's address is the event's.
    pub fn page_navigated(&self, web_id: &str, url: &str) {
        if let Some(id) = self.id_of_page(web_id) {
            self.navigated(&id, url);
        }
    }

    /// A tab's page is showing in the panel (a person can watch it), or has
    /// been switched away from.
    pub fn page_shown(&self, web_id: &str, shown: bool) {
        if let Some(id) = self.id_of_page(web_id) {
            self.set_visible(&id, shown);
        }
    }

    /// The person put their hands on a page's tab.
    pub fn take_over_page(&self, web_id: &str) {
        if let Some(id) = self.id_of_page(web_id) {
            self.take_over(&id);
        }
    }

    /// The person let a page's tab go.
    pub fn release_page(&self, web_id: &str) {
        if let Some(id) = self.id_of_page(web_id) {
            self.release(&id);
        }
    }

    /// The tab whose page is `web_id` (`seen` keeps the id in the title).
    fn id_of_page(&self, web_id: &str) -> Option<String> {
        self.state
            .borrow()
            .tabs
            .iter()
            .find(|(_, tab)| tab.page.id() == web_id)
            .map(|(id, _)| id.clone())
    }
}

fn found_in(answer: &str) -> Option<bool> {
    serde_json::from_str::<serde_json::Value>(answer)
        .ok()?
        .get("found")
        .and_then(serde_json::Value::as_bool)
}

/// The exact origin of an `http(s)` address, normalized only for case and
/// default port. `None` for anything without a secure delivery origin: HTTPS
/// is required, with only the explicit `http://localhost` and
/// `http://127.0.0.1` development exceptions. No subdomain wildcard, no
/// userinfo, no control characters.
pub fn origin_of(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() || url.len() > 2048 || url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let authority = rest
        .split(|c| matches!(c, '/' | '?' | '#'))
        .next()
        .unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return None;
    }
    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let host = &authority[..=end];
        let tail = &authority[end + 1..];
        if tail.is_empty() {
            (host, None)
        } else {
            let port = tail.strip_prefix(':')?;
            (host, Some(port))
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (host, Some(port)),
            _ => (authority, None),
        }
    };
    if host.is_empty()
        || host.contains('*')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'))
    {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let port = match port {
        Some(port) => {
            if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n: u16 = port.parse().ok()?;
            if n == 0 {
                return None;
            }
            Some(n)
        }
        None => None,
    };
    if scheme == "http" && host != "localhost" && host != "127.0.0.1" {
        return None;
    }
    let default = if scheme == "https" { 443 } else { 80 };
    match port {
        Some(port) if port != default => Some(format!("{scheme}://{host}:{port}")),
        _ => Some(format!("{scheme}://{host}")),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
