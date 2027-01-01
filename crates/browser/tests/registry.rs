//! The registry's rules, on a page that is a table (issue #472): who may name
//! which tab, what a snapshot's refs are worth, one queue per tab, and nothing
//! a person's field carries into a reply.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use zeron_browser::{Limits, Page, Pages, Registry};
use zeron_proto::browser::{
    BrowserCall, BrowserError, BrowserHandoffOutcome, BrowserSecretHandoff, Snapshot, StaleCause,
};

/// A page that is what a test says it is: its address, its loading state, the
/// answers its scripts get, and how many times it was told what to do.
#[derive(Default)]
struct FakePage {
    url: RefCell<String>,
    loading: RefCell<bool>,
    /// The answer to a snapshot's script.
    snapshot: RefCell<String>,
    /// The answer to an act's script (`ok`/`changed`/`said`, by action).
    acts: RefCell<HashMap<String, String>>,
    /// What it was asked, in order (`navigate:…`, `evaluate:…`, `close`).
    told: RefCell<Vec<String>>,
    /// The snapshot scripts it was asked to run, in order.
    snapshot_scripts: RefCell<Vec<String>>,
    /// The handoff scripts it was asked to run, in order.
    handoff_scripts: RefCell<Vec<String>>,
    /// What the page answers to a handoff (`{"ok":true}` unless set).
    handoff_answer: RefCell<Option<String>>,
    /// The page's own generation (`window.__zeronBrowser.generation`), which
    /// a DOM swap there bumps: a snapshot answers with it, and an act whose
    /// armed generation is not it is refused as stale.
    page_generation: std::sync::Mutex<u64>,
    closed: RefCell<bool>,
    /// How long an evaluation takes, to show two tabs going at once.
    slow: RefCell<Duration>,
    /// How many evaluations are running now, and the most at any time.
    running: AtomicU64,
    most: AtomicU64,
    /// The app's own id for it (`bot-<owner>-<n>`): what a person's viewer
    /// mounts when it opens the page.
    web_id: RefCell<String>,
}

impl FakePage {
    fn answering(snapshot: &str) -> Rc<Self> {
        let page = Rc::new(Self::default());
        *page.snapshot.borrow_mut() = snapshot.to_owned();
        // (A page's script starts at its first generation, as `BASE`'s does;
        // a DOM swap moves it on.)
        *page.page_generation.lock().unwrap() = 1;
        page
    }

    /// The page's own DOM moved (`script::BASE`'s observer): what it answers
    /// from now is a later generation, and an act armed at the old one is
    /// refused as stale before the host hears anything.
    fn dom_moved(&self) {
        *self.page_generation.lock().unwrap() += 1;
    }

    fn told_by(&self, prefix: &str) -> usize {
        self.told
            .borrow()
            .iter()
            .filter(|told| told.starts_with(prefix))
            .count()
    }
}

#[async_trait::async_trait(?Send)]
impl Page for FakePage {
    fn url(&self) -> String {
        self.url.borrow().clone()
    }
    fn title(&self) -> Option<String> {
        Some("Example".into())
    }
    fn loading(&self) -> bool {
        *self.loading.borrow()
    }
    fn navigate(&self, url: &str) -> Result<(), String> {
        self.told.borrow_mut().push(format!("navigate:{url}"));
        *self.url.borrow_mut() = url.to_owned();
        Ok(())
    }
    fn reload(&self) -> Result<(), String> {
        self.told.borrow_mut().push("reload".into());
        Ok(())
    }
    fn back(&self) -> Result<(), String> {
        self.told.borrow_mut().push("back".into());
        Ok(())
    }
    fn forward(&self) -> Result<(), String> {
        self.told.borrow_mut().push("forward".into());
        Ok(())
    }
    async fn evaluate(&self, script: &str) -> Result<String, String> {
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(running, Ordering::SeqCst);
            // (The refs' home is idempotent and quick: a test's page counts it
        // as `base`, not as work.)
        let action = if script.contains("window.__zeronBrowser = state") {
            "base".to_owned()
        } else if script.contains("LIMIT = 400") {
            "snapshot".to_owned()
        } else {
            script
                .split("const action = ")
                .nth(1)
                .and_then(|rest| rest.split(',').next())
                .map(|action| action.trim_matches('"').to_owned())
                .unwrap_or_default()
        };
        self.told.borrow_mut().push(format!("evaluate:{action}"));
        if action == "snapshot" {
            self.snapshot_scripts.borrow_mut().push(script.to_owned());
        }
        let slow = *self.slow.borrow();
        if !slow.is_zero() && action != "base" {
            tokio::time::sleep(slow).await;
        }
        // (The page's own generation: an act's armed generation is checked
        // here exactly as `script::ACT` checks it — `null` is unarmed, and a
        // number that is not the page's is stale. Nothing is exempt: a test
        // whose fake skips the check would pass on a script that always
        // answered "stale".)
        if action != "base" && action != "snapshot" {
            let armed = script
                .split("const armed = ")
                .nth(1)
                .and_then(|rest| rest.split(';').next())
                .map(|armed| armed.trim().to_owned())
                .unwrap_or_else(|| "null".to_owned());
            if armed != "null" {
                let armed = armed.parse::<u64>().unwrap_or(u64::MAX);
                if armed != *self.page_generation.lock().unwrap() {
                    return Ok(format!(
                        r#"{{"ok":false,"error":"refs went stale (the page loaded a new document)","stale":"document-changed","generation":{}}}"#,
                        *self.page_generation.lock().unwrap()
                    ));
                }
            }
        }
        self.running.fetch_sub(1, Ordering::SeqCst);
        match action.as_str() {
            "base" => Ok("null".into()),
            "snapshot" => {
                // (Its answer carries the page's own generation, as
                // `script::SNAPSHOT` does.)
                let answer = self
                    .snapshot
                    .borrow()
                    .replace("\"generation\":1", &format!("\"generation\":{}", *self.page_generation.lock().unwrap()));
                Ok(answer)
            }
            other => Ok(self
                .acts
                .borrow()
                .get(other)
                .cloned()
                .unwrap_or_else(|| format!(r#"{{"ok":true,"changed":false,"said":"{other}"}}"#))),
        }
    }
    async fn pause(&self, d: Duration) {
        tokio::time::sleep(d).await;
    }
    async fn handoff(&self, script: &str) -> Result<String, String> {
        self.handoff_scripts.borrow_mut().push(script.to_owned());
        self.told.borrow_mut().push("handoff".into());
        Ok(self
            .handoff_answer
            .borrow()
            .clone()
            .unwrap_or_else(|| r#"{"ok":true}"#.into()))
    }
    fn screenshot(&self, _max_side: u32) -> Result<(String, u32, u32), String> {
        Ok(("cG5n".into(), 800, 600))
    }
    fn id(&self) -> String {
        let web_id = self.web_id.borrow().clone();
        if web_id.is_empty() { "fake-page".into() } else { web_id }
    }
    fn close(&self) {
        self.told.borrow_mut().push("close".into());
        *self.closed.borrow_mut() = true;
    }
}

/// What the page's script answers for a page of two nodes.
fn two_nodes(generation: u64) -> String {
    format!(
        r#"{{"nodes":[
            {{"ref":"e1","role":"textbox","name":"Search","kind":"search","depth":1}},
            {{"ref":"e2","role":"button","name":"Go","depth":1}},
            {{"ref":"e3","role":"textbox","name":"Password","kind":"password","depth":1}}
        ],"truncated":false,"url":"https://example.com/","title":"Example","generation":{generation}}}"#
    )
}

/// The fakes a registry makes, by the address they were opened at.
type Made = Rc<RefCell<HashMap<String, Rc<FakePage>>>>;

/// A registry whose pages are all this test's fakes, by the address they were
/// opened at.
fn registry(pages: Vec<(String, Rc<FakePage>)>) -> (Registry, Made) {
    let made: Made = Rc::new(RefCell::new(pages.into_iter().collect()));
    let by_url = made.clone();
    let make: Pages = Rc::new(move |_owner, call: &BrowserCall| {
        let url = call.url.clone().unwrap_or_default();
        by_url
            .borrow()
            .get(&url)
            .cloned()
            .map(|page| page as Rc<dyn Page>)
            .ok_or_else(|| format!("no page for `{url}` in this test"))
    });
    (Registry::new(make, Limits::default()), made)
}

fn open(url: &str) -> BrowserCall {
    BrowserCall {
        action: "open".into(),
        url: Some(url.into()),
        ..Default::default()
    }
}

fn on(tab: &str, action: &str) -> BrowserCall {
    BrowserCall {
        action: action.into(),
        tab: Some(tab.into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn every_chat_reaches_every_tab_in_the_window_and_unknown_names_are_refused() {
    let page = FakePage::answering(&two_nodes(1));
    *page.web_id.borrow_mut() = "bot-chata-1".into();
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    let opened = registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let tab = opened.tab.unwrap();
    assert_eq!(tab.id, "tab-1");
    assert_eq!(tab.owner, "chat-a");
    assert_eq!(page.told_by("navigate:https://a.test/"), 1);

    // The owner-scoped helper still reports attribution, while `list` is the
    // whole window: another chat sees this tab too (issue #1040).
    assert_eq!(registry.tabs("chat-a").len(), 1);
    assert!(registry.tabs("chat-b").is_empty());
    let listed = registry
        .call("chat-b", BrowserCall { action: "list".into(), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(listed.tabs.len(), 1);
    assert_eq!(listed.tabs[0].id, "tab-1");
    assert_eq!(listed.tabs[0].owner, "chat-a");

    // Another chat may name it (by registry id or page id), inspect it, and
    // act on it; an unnamed call falls back to the window's tab too.
    let snapshot = registry
        .call("chat-b", on("tab-1", "snapshot"))
        .await
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(snapshot.tab, "tab-1");
    let by_web = registry.call("chat-b", on("bot-chata-1", "status")).await.unwrap();
    assert_eq!(by_web.tab.unwrap().id, "tab-1");
    registry.call("chat-b", click(&ref_of(&snapshot, "Go"))).await.unwrap();
    assert_eq!(page.told_by("evaluate:click"), 1);
    registry
        .call("chat-b", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap();

    // A name that is no tab in the window is still refused, never a guess.
    let refused = registry.call("chat-b", on("tab-99", "snapshot")).await.unwrap_err();
    assert!(matches!(refused, BrowserError::NoSuchTab { ref tab } if tab == "tab-99"));

    // And another chat may close it; the page goes with the tab.
    registry.call("chat-b", on("tab-1", "close")).await.unwrap();
    assert!(*page.closed.borrow());
    assert!(registry.all().is_empty());
}

/// The ref a snapshot gave the node named `name` (refs carry their snapshot's
/// generation: `e2@3`).
fn ref_of(snapshot: &Snapshot, name: &str) -> String {
    snapshot
        .nodes
        .iter()
        .find(|node| node.name == name)
        .map(|node| node.reference.clone())
        .unwrap_or_else(|| panic!("no node named `{name}` in {snapshot:?}"))
}

fn click(reference: &str) -> BrowserCall {
    BrowserCall {
        action: "click".into(),
        r#ref_id: Some(reference.into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn every_chat_s_tabs_are_listed_with_the_page_a_viewer_mounts() {
    // (Issue #535: the person's viewer sees the whole window, and needs the
    // page's own id — not the registry's `tab-N` — to mount it.)
    let a = FakePage::answering(&two_nodes(1));
    *a.web_id.borrow_mut() = "bot-chata-1".into();
    let b = FakePage::answering(&two_nodes(1));
    *b.web_id.borrow_mut() = "bot-chatb-1".into();
    let (registry, _) = registry(vec![
        ("https://a.test/".into(), a.clone()),
        ("https://b.test/".into(), b.clone()),
    ]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    registry.call("chat-b", open("https://b.test/")).await.unwrap();
    let all = registry.all();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].owner, "chat-a");
    assert_eq!(all[0].web.as_deref(), Some("bot-chata-1"));
    assert_eq!(all[1].owner, "chat-b");
    assert_eq!(all[1].web.as_deref(), Some("bot-chatb-1"));
    // (The owner-scoped helper still reads attribution; `list` will name both.)
    assert_eq!(registry.tabs("chat-a").len(), 1);
}

#[tokio::test]
async fn a_tab_the_person_opened_is_listed_and_acted_on_by_any_chat() {
    let page = FakePage::answering(&two_nodes(1));
    *page.web_id.borrow_mut() = "panel-browser-1".into();
    let (registry, _) = registry(Vec::new());
    let id = registry.follow_page(zeron_browser::PERSON, page.clone() as Rc<dyn Page>);
    assert_eq!(id, "tab-1");
    // (Following the same page again keeps the tab, its refs and its id.)
    assert_eq!(registry.follow_page(zeron_browser::PERSON, page.clone() as Rc<dyn Page>), id);
    assert_eq!(registry.all().len(), 1);

    let listed = registry
        .call("chat-a", BrowserCall { action: "list".into(), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(listed.tabs.len(), 1);
    assert_eq!(listed.tabs[0].id, "tab-1");
    assert_eq!(listed.tabs[0].owner, zeron_browser::PERSON);
    assert_eq!(listed.tabs[0].web.as_deref(), Some("panel-browser-1"));

    // A chat reads and acts on the person's tab, and the person's takeover
    // still refuses every chat until they let it go.
    let snapshot = registry
        .call("chat-a", on("tab-1", "snapshot"))
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let password = ref_of(&snapshot, "Password");
    let refused = registry
        .call(
            "chat-b",
            BrowserCall {
                action: "fill".into(),
                r#ref_id: Some(password),
                text: Some("hunter2".into()),
                tab: Some("panel-browser-1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, BrowserError::Sensitive { .. }));
    assert_eq!(page.told_by("evaluate:fill"), 0);

    registry.take_over_page("panel-browser-1");
    let refused = registry.call("chat-a", on("tab-1", "click")).await.unwrap_err();
    assert!(matches!(refused, BrowserError::TakenOver { .. }));
    registry.release_page("panel-browser-1");
    registry
        .call("chat-a", click(&ref_of(&snapshot, "Go")))
        .await
        .unwrap();

    // The person closing it drops the tab without closing a page that is
    // already going.
    assert!(registry.forget_page("panel-browser-1"));
    assert!(!registry.forget_page("panel-browser-1"));
    assert!(registry.all().is_empty());
    assert!(!*page.closed.borrow());
}

#[tokio::test]
async fn a_ref_acts_on_the_page_it_came_from_and_a_dom_swap_retires_it() {
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let opened = registry.call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() }).await.unwrap();
    let snapshot = opened.snapshot.unwrap();
    assert_eq!(snapshot.nodes.len(), 3);
    assert_eq!(page.told_by("evaluate:base"), 1, "the refs' home is run before a snapshot");
    assert_eq!(page.told_by("evaluate:snapshot"), 1);

    let go = ref_of(&snapshot, "Go");
    assert!(go.ends_with("@1"), "a ref names its generation: {go}");
    let clicked = registry.call("chat-a", click(&go)).await.unwrap();
    assert_eq!(clicked.said.as_deref(), Some("click"));
    // The script got the ref as JSON, not as page text.
    assert_eq!(page.told_by("evaluate:click"), 1);

    // The page moved on (a navigation or a DOM swap): the old refs are gone.
    registry.changed("tab-1");
    let refused = registry.call("chat-a", click(&go)).await.unwrap_err();
    assert!(matches!(refused, BrowserError::StaleRef { ref reference, .. } if reference == &go));
    assert_eq!(page.told_by("evaluate:click"), 1);

    // A ref no snapshot made is not a selector to try.
    let refused = registry
        .call("chat-a", BrowserCall { action: "click".into(), r#ref_id: Some("document.querySelector('a')".into()), ..Default::default() })
        .await
        .unwrap_err();
    assert!(matches!(refused, BrowserError::UnknownRef { .. }));
}

#[tokio::test]
async fn a_page_that_says_it_changed_keeps_its_refs_and_says_changed() {
    // (An act reply's `changed` is a look-at-it signal, not a retirement: a
    // node still in the page keeps its ref.)
    let page = FakePage::answering(&two_nodes(1));
    page.acts.borrow_mut().insert(
        "click".into(),
        r#"{"ok":true,"changed":true,"said":"clicked e2"}"#.into(),
    );
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let snapshot = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let go = ref_of(&snapshot, "Go");
    let first = registry.call("chat-a", click(&go)).await.unwrap();
    assert!(first.changed, "the act's changed was not passed on");
    registry.call("chat-a", click(&go)).await.unwrap();
    assert_eq!(page.told_by("evaluate:click"), 2);
}

#[tokio::test]
async fn the_pages_own_swap_retires_a_ref_before_the_host_hears_of_it() {
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let snapshot = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let go = ref_of(&snapshot, "Go");
    // (No `changed` from the host: the page's own document moved, and an act
    // at a ref of the generation before it is refused as stale, naming the
    // live generation.)
    page.dom_moved();
    let refused = registry.call("chat-a", click(&go)).await.unwrap_err();
    assert!(
        matches!(
            refused,
            BrowserError::StaleRef {
                ref reference,
                cause: StaleCause::DocumentChanged,
                current_generation: 2,
            } if reference == &go
        ),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_persons_field_takes_no_typing_and_carries_no_value() {
    let page = FakePage::answering(&two_nodes(1));
    page.acts.borrow_mut().insert(
        "text".into(),
        r#"{"ok":true,"changed":false,"found":true}"#.into(),
    );
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let snapshot = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    // What the snapshot holds is the field's name, never its value.
    let password = ref_of(&snapshot, "Password");
    let password_node = snapshot.nodes.iter().find(|node| node.name == "Password").unwrap();
    assert!(password_node.sensitive);
    assert!(password_node.states.iter().any(|state| state == "password"));
    assert!(!snapshot.nodes.iter().any(|node| node.name.contains("hunter2")));

    let refused = registry
        .call(
            "chat-a",
            BrowserCall {
                action: "fill".into(),
                r#ref_id: Some(password.clone()),
                text: Some("hunter2".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, BrowserError::Sensitive { ref reference, .. } if reference == &password));
    assert!(refused.to_string().contains("person's to do"));
    // Nothing was typed: the page never saw the field.
    assert_eq!(page.told_by("evaluate:fill"), 0);

    // A plain field takes it.
    let search = ref_of(&snapshot, "Search");
    registry
        .call(
            "chat-a",
            BrowserCall {
                action: "fill".into(),
                r#ref_id: Some(search),
                text: Some("cats".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.told_by("evaluate:fill"), 1);
}

#[tokio::test]
async fn one_tab_at_a_time_and_two_tabs_at_once() {
    let first = FakePage::answering(&two_nodes(1));
    *first.slow.borrow_mut() = Duration::from_millis(200);
    let second = FakePage::answering(&two_nodes(1));
    *second.slow.borrow_mut() = Duration::from_millis(200);
    let (registry, _) = registry(vec![
        ("https://a.test/".into(), first.clone()),
        ("https://b.test/".into(), second.clone()),
    ]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    registry.call("chat-a", open("https://b.test/")).await.unwrap();

    // Two calls on the same tab are one after the other: one page's script
    // at a time.
    let (one, two) = tokio::join!(
        registry.call("chat-a", on("tab-1", "snapshot")),
        registry.call("chat-a", on("tab-1", "snapshot")),
    );
    one.unwrap();
    two.unwrap();
    assert_eq!(first.most.load(Ordering::SeqCst), 1);

    // Two tabs are two queues: their scripts run at the same time.
    *first.slow.borrow_mut() = Duration::from_millis(200);
    *second.slow.borrow_mut() = Duration::from_millis(200);
    first.most.store(0, Ordering::SeqCst);
    second.most.store(0, Ordering::SeqCst);
    let started = std::time::Instant::now();
    let (one, two) = tokio::join!(
        registry.call("chat-a", on("tab-1", "snapshot")),
        registry.call("chat-a", on("tab-2", "snapshot")),
    );
    one.unwrap();
    two.unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(350),
        "two tabs waited on each other: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_taken_over_tab_is_the_persons_until_they_let_go() {
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let snapshot = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let go = ref_of(&snapshot, "Go");
    registry.take_over("tab-1");
    let refused = registry.call("chat-a", click(&go)).await.unwrap_err();
    assert!(matches!(refused, BrowserError::TakenOver { .. }));
    // Naming a tab still works (a caller may ask where it is), and so does
    // listing.
    assert!(registry.call("chat-a", on("tab-1", "status")).await.unwrap().tab.unwrap().taken_over);
    registry.release("tab-1");
    // Let go: the page did not move, so the ref the person's use interrupted
    // still names its node.
    registry.call("chat-a", click(&go)).await.unwrap();
    let after = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(ref_of(&after, "Go"), go, "a release reissued a ref");
}

#[tokio::test]
async fn a_chat_holds_what_its_limit_allows_and_the_host_evicts_the_idle() {
    let mut pages = Vec::new();
    for i in 0..4 {
        pages.push((format!("https://{i}.test/"), FakePage::answering(&two_nodes(1))));
    }
    let made: Made = Rc::new(RefCell::new(pages.into_iter().collect()));
    let by_url = made.clone();
    let make: Pages = Rc::new(move |_owner, call: &BrowserCall| {
        let url = call.url.clone().unwrap_or_default();
        by_url
            .borrow()
            .get(&url)
            .cloned()
            .map(|page| page as Rc<dyn Page>)
            .ok_or_else(|| format!("no page for `{url}`"))
    });
    let registry = Registry::new(make, Limits { per_owner: 2, total: 3 });
    registry.call("chat-a", open("https://0.test/")).await.unwrap();
    registry.call("chat-a", open("https://1.test/")).await.unwrap();
    let refused = registry.call("chat-a", open("https://2.test/")).await.unwrap_err();
    assert!(refused.to_string().contains("holds 2 tabs already"));
    // Another chat opens the host's last place, and the idle one gives it up:
    // chat-a's least recently used tab.
    registry.call("chat-b", open("https://2.test/")).await.unwrap();
    registry.call("chat-b", open("https://3.test/")).await.unwrap();
    let remaining: Vec<String> = registry.tabs("chat-a").into_iter().map(|tab| tab.id).collect();
    assert_eq!(remaining.len(), 1, "chat-a's idle tab was not evicted: {remaining:?}");
    let closed = *made.borrow()["https://0.test/"].closed.borrow();
    assert!(closed, "the evicted tab's page was not let go");
}

#[tokio::test]
async fn closing_a_tab_closes_its_page_and_its_name() {
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    registry.call("chat-a", on("tab-1", "close")).await.unwrap();
    assert!(*page.closed.borrow());
    let refused = registry.call("chat-a", on("tab-1", "snapshot")).await.unwrap_err();
    assert!(matches!(refused, BrowserError::NoSuchTab { .. }));
}

#[tokio::test]
async fn a_verb_the_browser_does_not_know_is_refused_by_name() {
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let refused = registry
        .call("chat-a", BrowserCall { action: "evaluate".into(), tab: Some("tab-1".into()), ..Default::default() })
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("is not a browser action"));
    assert_eq!(page.told_by("evaluate:"), 0);
}

#[tokio::test]
async fn wait_polls_unarmed_so_the_pages_generation_never_makes_it_stale() {
    let page = FakePage::answering(&two_nodes(1));
    // (The page's generation is 1 after `BASE`; a poll armed at 0 would be
    // refused as stale and the wait would say it did not come. The fake now
    // checks the armed generation for every action, as `script::ACT` does,
    // so this fails if a poll is armed at a generation of its own.)
    *page.page_generation.lock().unwrap() = 1;
    page.acts.borrow_mut().insert(
        "text".into(),
        r#"{"ok":true,"changed":false,"found":true}"#.into(),
    );
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let waited = registry
        .call(
            "chat-a",
            BrowserCall {
                action: "wait".into(),
                text_as: Some("Done".into()),
                timeout_ms: Some(500),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(waited.said.as_deref().unwrap_or_default().contains("`Done` appeared"));
}

#[tokio::test]
async fn an_old_ref_is_stale_even_when_the_new_snapshot_reused_its_number() {
    // (Issue #533: a ref is a snapshot's, not a number's. The page starts its
    // numbering over after a navigation, so the new page's `e2` is another
    // node than the old page's, and an old `e2` resolved to it and clicked.)
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let first = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let old_ref = first.nodes[1].reference.clone();

    // The page navigated (the host heard it) and a new snapshot was taken:
    // the same numbers now name other nodes.
    registry.changed("tab-1");
    page.dom_moved();
    let second = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    assert_ne!(second.nodes[1].reference, old_ref, "a ref carries its generation");

    // The old ref is refused, not quietly acted on: the page never sees it.
    let refused = registry
        .call("chat-a", BrowserCall { action: "click".into(), r#ref_id: Some(old_ref), ..Default::default() })
        .await
        .unwrap_err();
    assert!(
        matches!(refused, BrowserError::StaleRef { .. }),
        "an old ref must be stale, not resolve to the new page's `e2`: {refused:?}"
    );
    assert_eq!(page.told_by("evaluate:click"), 0, "an old ref reached the page");

    // The new snapshot's own ref is the one that acts.
    registry
        .call(
            "chat-a",
            BrowserCall {
                action: "click".into(),
                r#ref_id: Some(second.nodes[1].reference.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.told_by("evaluate:click"), 1);
}

#[tokio::test]
async fn a_tab_says_where_the_page_went_after_it_moved() {
    // (Issue #534: a link followed inside the page moves it with no call of
    // this chat's, and the tab kept the address it was opened at.)
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();

    // The page's own controller reports the navigation, as the panel's does
    // (`apps/zgx/src/browser.rs`'s `page_changed`).
    *page.url.borrow_mut() = "https://a.test/articles/1".into();
    registry.changed("tab-1");

    let listed = registry.tabs("chat-a");
    assert_eq!(listed[0].url, "https://a.test/articles/1", "`list` says where the page is");
    let status = registry.call("chat-a", on("tab-1", "status")).await.unwrap();
    assert_eq!(
        status.tab.unwrap().url,
        "https://a.test/articles/1",
        "`status` says where the page is"
    );

    // The navigation's own event carries the address, so the tab is right even
    // where the host's published page state is a frame behind it.
    registry.page_navigated("fake-page", "https://a.test/articles/2");
    let listed = registry.tabs("chat-a");
    assert_eq!(listed[0].url, "https://a.test/articles/2");

    // A snapshot is the page's own latest word on where it is, too.
    *page.url.borrow_mut() = "https://a.test/articles/3".into();
    *page.snapshot.borrow_mut() = two_nodes(1).replace(
        "\"url\":\"https://example.com/\"",
        "\"url\":\"https://a.test/articles/3\"",
    );
    registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap();
    let listed = registry.tabs("chat-a");
    assert_eq!(listed[0].url, "https://a.test/articles/3");
}

#[tokio::test]
async fn a_snapshot_keeps_the_refs_of_nodes_still_in_the_page() {
    // (A ref is its element's, not one snapshot's: reading the page again to
    // check what happened must not kill every ref the model was holding.)
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let first = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let second = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let refs = |snapshot: &Snapshot| snapshot.nodes.iter().map(|node| node.reference.clone()).collect::<Vec<_>>();
    assert_eq!(refs(&first), refs(&second), "a second snapshot reissued refs");
    assert_eq!(first.generation, second.generation, "a snapshot advanced the generation");
    // (The first snapshot's ref still acts after the second.)
    registry.call("chat-a", click(&ref_of(&first, "Go"))).await.unwrap();
    assert_eq!(page.told_by("evaluate:click"), 1);
}

#[tokio::test]
async fn a_node_that_left_the_page_is_stale_and_the_live_generation_is_named() {
    let page = FakePage::answering(&two_nodes(1));
    page.acts.borrow_mut().insert(
        "click".into(),
        r#"{"ok":false,"error":"ref e2 left the page","stale":"node-gone","generation":1}"#.into(),
    );
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let snapshot = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let go = ref_of(&snapshot, "Go");
    let refused = registry.call("chat-a", click(&go)).await.unwrap_err();
    assert!(
        matches!(
            refused,
            BrowserError::StaleRef {
                ref reference,
                cause: StaleCause::NodeRemoved,
                current_generation: 1,
            } if reference == &go
        ),
        "a node that left the page must be stale for that reason: {refused:?}"
    );
    assert!(refused.to_string().contains("generation is 1"), "{refused}");
    // (Only that ref is gone; another still acts.)
    page.acts.borrow_mut().remove("click");
    registry.call("chat-a", click(&ref_of(&snapshot, "Search"))).await.unwrap();
}

#[tokio::test]
async fn a_replaced_document_stales_the_refs_and_bumps_the_live_generation() {
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let snapshot = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let go = ref_of(&snapshot, "Go");
    // (A navigation the host did not hear about: the page's own document
    // generation moved, and the act says which one is live.)
    page.dom_moved();
    let refused = registry.call("chat-a", click(&go)).await.unwrap_err();
    assert!(
        matches!(
            refused,
            BrowserError::StaleRef {
                ref reference,
                cause: StaleCause::DocumentChanged,
                current_generation: 2,
            } if reference == &go
        ),
        "a replaced document must name the live generation: {refused:?}"
    );
    assert!(refused.to_string().contains("generation is 2"), "{refused}");
    let after = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(after.generation, 2);
    assert!(after.nodes.iter().all(|node| node.reference.ends_with("@2")));
}

#[tokio::test]
async fn an_act_can_answer_with_a_fresh_snapshot_and_changed() {
    let page = FakePage::answering(&two_nodes(1));
    page.acts.borrow_mut().insert(
        "click".into(),
        r#"{"ok":true,"changed":true,"said":"clicked e2"}"#.into(),
    );
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let snapshot = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let go = ref_of(&snapshot, "Go");
    let answered = registry
        .call(
            "chat-a",
            BrowserCall {
                action: "click".into(),
                r#ref_id: Some(go.clone()),
                include_snapshot: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(answered.changed, true);
    let after = answered.snapshot.expect("includeSnapshot returned no snapshot");
    assert_eq!(ref_of(&after, "Go"), go, "the fresh snapshot reissued the ref");
}

#[tokio::test]
async fn snapshot_filters_are_json_quoted_and_a_ref_scope_resolves_to_the_page_ref() {
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://a.test/".into(), page.clone())]);
    registry.call("chat-a", open("https://a.test/")).await.unwrap();
    let snapshot = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let go = ref_of(&snapshot, "Go");

    // A ref scope resolves through the live snapshot to the page's own ref
    // (`e2`, not the caller's `e2@1`), and all three filters are quoted JSON.
    registry
        .call(
            "chat-a",
            BrowserCall {
                action: "snapshot".into(),
                scope: Some(go.clone()),
                role: Some("button".into()),
                name_contains: Some("Go\"); globalThis.pwned = true; //".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let script = page.snapshot_scripts.borrow().last().cloned().unwrap();
    assert!(script.contains("const scopeArg = \"e2\""), "scope did not resolve to the page ref");
    assert!(!script.contains(&format!("\"{go}\"")));
    assert!(script.contains("roleArg = \"button\""), "{script}");
    assert!(script.contains("globalThis.pwned"), "the filter must be quoted, not dropped");
    assert!(script.contains("\\\"); globalThis.pwned = true; //"), "the filter must be JSON-escaped in the script");
    assert!(!script.contains("nameArg = \");"), "the filter was pasted as raw script text");

    // A ref scope that names no live ref is refused, not treated as a landmark.
    let refused = registry
        .call(
            "chat-a",
            BrowserCall {
                action: "snapshot".into(),
                scope: Some("e99@1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, BrowserError::UnknownRef { .. }), "{refused:?}");
}


fn login_call(reference: &str, service: &str, field_kind: &str) -> BrowserCall {
    BrowserCall {
        action: "login".into(),
        tab: Some("tab-1".into()),
        service: Some(service.into()),
        field_kind: Some(field_kind.into()),
        r#ref_id: Some(reference.into()),
        ..Default::default()
    }
}

fn handoff_for(
    request: &zeron_proto::browser::BrowserLoginRequest,
    nonce: &str,
    value: &str,
) -> BrowserSecretHandoff {
    BrowserSecretHandoff {
        request_id: request.request_id.clone(),
        tab_id: request.tab_id.clone(),
        generation: request.generation,
        origin: request.origin.clone(),
        target_ref: request.target_ref.clone(),
        field_kind: request.field_kind.clone(),
        nonce: nonce.into(),
        expires_at: request.expires_at,
        value: value.into(),
    }
}

#[tokio::test]
async fn a_login_request_is_metadata_only_and_a_handoff_fills_once() {
    let page = FakePage::answering(&two_nodes(1));
    let (registry, _) = registry(vec![("https://example.com/".into(), page.clone())]);
    registry.call("chat-a", open("https://example.com/")).await.unwrap();
    let snapshot = registry
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let password = ref_of(&snapshot, "Password");

    let reply = registry
        .call("chat-a", login_call(&password, "mail", "password"))
        .await
        .unwrap();
    let request = reply.login.clone().expect("a login request");
    let wire = serde_json::to_string(&reply).unwrap();
    assert!(!wire.contains("secret"), "{wire}");
    assert_eq!(request.origin, "https://example.com");
    assert_eq!(request.service, "mail");
    assert_eq!(request.field_kind, "password");
    assert!(request.accounts.is_empty());
    assert_eq!(request.target_ref, format!("e3@{}", request.generation));

    // A mismatched origin is refused before the page sees anything.
    let mut wrong = handoff_for(&request, "nonce-1", "hunter2-value");
    wrong.origin = "https://evil.example".into();
    assert!(registry.apply_handoff("chat-a", wrong).await.is_err());
    assert!(page.handoff_scripts.borrow().is_empty());

    // The approved handoff reaches only the fixed handoff script; the value
    // is JSON-quoted into it and never returned.
    let evaluated_before = page.told_by("evaluate:");
    let good = handoff_for(&request, "nonce-2", "hunter2-value");
    let outcome = registry.apply_handoff("chat-a", good.clone()).await.unwrap();
    assert_eq!(outcome, BrowserHandoffOutcome::Succeeded);
    let script = page.handoff_scripts.borrow().last().cloned().unwrap();
    assert!(script.contains(r#"value = "hunter2-value""#), "{script}");
    assert!(script.contains(r#"origin = "https://example.com""#), "{script}");
    assert_eq!(
        page.told_by("evaluate:"),
        evaluated_before,
        "a handoff is not a generic page call"
    );

    // The request and nonce are spent: a replay is refused.
    let replay = registry.apply_handoff("chat-a", good).await;
    assert!(replay.is_err(), "a handoff must be one-time");
}

#[tokio::test]
async fn a_takeover_or_navigation_invalidates_a_pending_handoff() {
    let page = FakePage::answering(&two_nodes(1));
    let (reg1, _) = registry(vec![("https://example.com/".into(), page.clone())]);
    reg1.call("chat-a", open("https://example.com/")).await.unwrap();
    let snapshot = reg1
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let password = ref_of(&snapshot, "Password");
    let first = reg1
        .call("chat-a", login_call(&password, "mail", "password"))
        .await
        .unwrap()
        .login
        .unwrap();
    reg1.take_over("tab-1");
    let refused = reg1
        .apply_handoff("chat-a", handoff_for(&first, "n1", "value-1"))
        .await;
    assert!(refused.is_err(), "a taken-over tab must refuse a handoff");
    assert!(page.handoff_scripts.borrow().is_empty());
    reg1.release("tab-1");

    let second = reg1
        .call("chat-a", login_call(&password, "mail", "password"))
        .await
        .unwrap()
        .login
        .unwrap();
    reg1.page_navigated(page.id().as_str(), "https://elsewhere.example/");
    // No page has this web id in the fake; navigate the tab directly instead.
    reg1
        .call("chat-a", BrowserCall { action: "navigate".into(), tab: Some("tab-1".into()), url: Some("https://elsewhere.example/".into()), ..Default::default() })
        .await
        .unwrap();
    let outcome = reg1
        .apply_handoff("chat-a", handoff_for(&second, "n2", "value-2"))
        .await;
    assert!(outcome.is_err(), "navigation invalidates the pending request");
    assert!(page.handoff_scripts.borrow().is_empty());

    // A cancelled page answer returns Cancelled, never a value.
    *page.handoff_answer.borrow_mut() = Some(r#"{"ok":false}"#.into());
    let page2 = FakePage::answering(&two_nodes(1));
    *page2.handoff_answer.borrow_mut() = Some(r#"{"ok":false}"#.into());
    let (reg2, _) = registry(vec![("https://example.com/".into(), page2.clone())]);
    reg2.call("chat-a", open("https://example.com/")).await.unwrap();
    let snapshot = reg2
        .call("chat-a", BrowserCall { action: "snapshot".into(), ..Default::default() })
        .await
        .unwrap()
        .snapshot
        .unwrap();
    let password = ref_of(&snapshot, "Password");
    let third = reg2
        .call("chat-a", login_call(&password, "mail", "password"))
        .await
        .unwrap()
        .login
        .unwrap();
    let outcome = reg2
        .apply_handoff("chat-a", handoff_for(&third, "n3", "value-3"))
        .await
        .unwrap();
    assert_eq!(outcome, BrowserHandoffOutcome::Cancelled);
}

#[test]
fn an_origin_is_exact_and_https_only_with_local_dev_exceptions() {
    use zeron_browser::origin_of;
    assert_eq!(origin_of("https://Example.com:443/login"), Some("https://example.com".into()));
    assert_eq!(origin_of("https://example.com:8443/login"), Some("https://example.com:8443".into()));
    assert_eq!(origin_of("http://localhost:3000/"), Some("http://localhost:3000".into()));
    assert_eq!(origin_of("http://127.0.0.1/"), Some("http://127.0.0.1".into()));
    assert_eq!(origin_of("http://example.com/"), None);
    assert_eq!(origin_of("https://*.example.com/"), None);
    assert_eq!(origin_of("https://user@example.com/"), None);
    assert_eq!(origin_of("https://example.com.evil.test/"), Some("https://example.com.evil.test".into()));
    assert_eq!(origin_of("javascript:alert(1)"), None);
}
