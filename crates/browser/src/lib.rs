//! The browser's semantics, kept apart from every host (issue #472).
//!
//! The zgx host owns the pages (`ui.web` controllers); this crate is what it
//! runs on them: a registry of tabs by owner, one queue per tab so two calls on
//! one page never interleave while another page's calls go ahead, the
//! bounded snapshot and its refs, and the acts a caller may take with a ref.
//!
//! [`Page`] is the host's half: a controller that can navigate, evaluate one of
//! [`script`]'s own scripts, and report where it is. Nothing a caller says
//! becomes JavaScript — the scripts are constants here, and the only things
//! that vary are a ref, a key and a string, each quoted into the script as JSON
//! and each of them bounded.
//!
//! The rules the tests hold, and why:
//!
//! - **A ref dies with its page.** [`Registry::changed`] bumps a tab's
//!   generation; a call naming a ref of an older generation is refused as
//!   stale, in words that say to take a new snapshot.
//! - **A person's field is a person's.** [`snapshot::sensitive`] marks what
//!   asks for a password, a payment, a one-time code or a confirmation; the
//!   snapshot never reads a value into the reply, and `fill` on such a node is
//!   refused.
//! - **One queue per tab.** A slow page blocks its own next call and nobody
//!   else's.
//! - **Ownership.** A tab belongs to the chat that opened it; another chat's
//!   name for it is [`BrowserError::NoSuchTab`], never a peek at it.

pub mod door;
mod registry;
mod script;
mod snapshot;

pub use registry::{Limits, Pages, Registry};
pub use script::{ACT, BASE, SNAPSHOT};
pub use snapshot::{RawNode, parse_snapshot};

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use zeron_proto::browser::{BrowserCall, BrowserReply};

/// The far end of one owner's calls: the zgx host the engine reaches, or the
/// engine's own side of the same wire. [`let_go`](Self::let_go) is how a call
/// that cannot be answered says so, in the owner's words.
pub type Answer = Box<dyn FnOnce(&str) + Send + 'static>;
pub type LetGo = Box<dyn FnOnce(&str) + Send + 'static>;

/// One side of the browser's calls: what the engine holds for one zgx host.
///
/// **A call is never answered on the caller's thread.** It is pushed to the
/// host, which runs it on its own (the page's scripts are the host's), and
/// [`peek`](Self::peek) reads what has come back since. A caller pushes, then
/// peeks on its own schedule — the same shape whichever transport the two are
/// joined by: the engine's in-memory client for a zgx beside it, or a socket
/// later.
pub trait Peek: Send + Sync {
    /// Send one call; `answer` hears it (or `let_go` hears why not), from
    /// wherever the host runs it.
    fn push(&self, call: BrowserCall, answer: Answer, let_go: LetGo);
    /// What the host has answered since the last peek: the tab's id, then its
    /// answer or the words it was refused in.
    fn peek(&self) -> Vec<(String, Result<BrowserReply, String>)>;
}

/// What one owner's [`Peek`] holds for the engine: the calls waiting for the
/// host, the answers waiting for the engine, and what each call means in the
/// owner's words.
pub struct Push {
    tab: String,
    inner: Arc<Mutex<Queue>>,
}

#[derive(Default)]
struct Queue {
    calls: VecDeque<BrowserCall>,
    told: VecDeque<(String, Result<BrowserReply, String>)>,
}

fn lock<T>(inner: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Push {
    /// `tab` is the engine's own name for the pair (a chat, once; per call).
    pub fn new(tab: impl Into<String>) -> Self {
        Self {
            tab: tab.into(),
            inner: Arc::new(Mutex::new(Queue::default())),
        }
    }

    /// The calls the host has not taken yet (the host's side of the same
    /// queue: it drains them as it runs them).
    pub fn take(&self) -> VecDeque<BrowserCall> {
        std::mem::take(&mut lock(&self.inner).calls)
    }

    /// Answer one call, by its place in [`take`](Self::take)'s order.
    pub fn answer(&self, answer: Result<BrowserReply, String>) {
        let mut queue = lock(&self.inner);
        let tab = self.tab.clone();
        queue.told.push_back((tab, answer));
    }

    /// Whether anything waits to be taken.
    pub fn is_empty(&self) -> bool {
        lock(&self.inner).calls.is_empty()
    }
}

impl Peek for Push {
    fn push(&self, call: BrowserCall, _answer: Answer, _let_go: LetGo) {
        lock(&self.inner).calls.push_back(call);
    }

    fn peek(&self) -> Vec<(String, Result<BrowserReply, String>)> {
        std::mem::take(&mut lock(&self.inner).told).into_iter().collect()
    }
}

/// How long a caller waits for one answer before saying the host did not
/// speak (a page's script has a second, a navigation a few).
pub const ANSWER_WAIT: Duration = Duration::from_secs(20);

/// Wait for `peek`'s next answer about `tab`, up to `wait`.
pub fn await_answer(
    peek: &dyn Peek,
    tab: &str,
    wait: Duration,
) -> Result<BrowserReply, String> {
    let until = std::time::Instant::now() + wait.max(Duration::from_millis(1));
    loop {
        for (answered, answer) in peek.peek() {
            if answered == tab {
                return answer;
            }
        }
        if std::time::Instant::now() >= until {
            return Err("the interface did not answer: its window may be closed".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// [`await_answer`] for a caller on a runtime: it sleeps without holding a
/// worker.
pub async fn await_answer_async(
    peek: &dyn Peek,
    tab: &str,
    wait: Duration,
) -> Result<BrowserReply, String> {
    let until = std::time::Instant::now() + wait.max(Duration::from_millis(1));
    loop {
        for (answered, answer) in peek.peek() {
            if answered == tab {
                return answer;
            }
        }
        if std::time::Instant::now() >= until {
            return Err("the interface did not answer: its window may be closed".into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// What a host's page controller does for a tab. Every call but
/// [`Page::evaluate`] is a command (it returns once the page has been told);
/// [`Page::settle`] is how long a caller waits for the page to stop loading.
#[async_trait(?Send)]
pub trait Page {
    /// Where the page is now.
    fn url(&self) -> String;
    /// What the page calls itself, when it says.
    fn title(&self) -> Option<String>;
    /// Whether the page is still loading.
    fn loading(&self) -> bool;
    /// Go to `url` (an `http(s)` address the host already allowed).
    fn navigate(&self, url: &str) -> Result<(), String>;
    /// Load the page again.
    fn reload(&self) -> Result<(), String>;
    /// A page back, or a page forward.
    fn back(&self) -> Result<(), String>;
    fn forward(&self) -> Result<(), String>;
    /// Run one of this crate's scripts in the page and answer its JSON.
    async fn evaluate(&self, script: &str) -> Result<String, String>;
    /// Wait until the page stops loading, or `timeout` passes.
    async fn settle(&self, timeout: Duration) {
        let until = std::time::Instant::now() + timeout;
        while self.loading() && std::time::Instant::now() < until {
            self.pause(Duration::from_millis(50)).await;
        }
    }
    /// Wait `d` (the registry's waits and [`Page::settle`]'s steps).
    async fn pause(&self, d: Duration);
    /// A picture of the page, as `(png base64, width, height)`: only where
    /// the host can take one (a platform view of its own), and only when the
    /// look itself is the question.
    fn screenshot(&self, _max_side: u32) -> Result<(String, u32, u32), String> {
        Err("this host cannot take a picture of a page".into())
    }
    /// The page's own id in the host (it names a tab's page when the app
    /// reports what happened to it).
    fn id(&self) -> String {
        String::new()
    }
    /// Let the page go.
    fn close(&self);
}
