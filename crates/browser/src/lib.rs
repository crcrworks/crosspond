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
//! - **A ref belongs to its element.** A new snapshot keeps the refs of nodes
//!   still in the page; [`Registry::changed`] (a replaced document) bumps a
//!   tab's generation, and a ref that left the page is refused as stale with
//!   the cause and the live generation.
//! - **A person's field is a person's.** [`snapshot::sensitive`] marks what
//!   asks for a password, a payment, a one-time code or a confirmation; the
//!   snapshot never reads a value into the reply, and `fill` on such a node is
//!   refused.
//! - **One queue per tab.** A slow page blocks its own next call and nobody
//!   else's.
//! - **Ownership is attribution, not a barrier.** A tab records the chat that
//!   opened it (or [`PERSON`] for a tab the person opened), and any chat may
//!   list, inspect and act on any tab in Crosspond's window; a tab the person
//!   took over still refuses acts until they let it go.

pub mod door;
mod registry;
mod script;
mod snapshot;

pub use registry::{Limits, Pages, Registry, origin_of};
pub use script::{ACT, BASE, HANDOFF, SNAPSHOT};

/// The owner name of a tab the person opened in Crosspond's own browser: it
/// belongs to no chat, and is still a tab every chat's `browser` may use.
pub const PERSON: &str = "person";
pub use snapshot::{RawNode, parse_snapshot};

use std::time::Duration;

use async_trait::async_trait;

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
    /// Deliver a person-approved one-time Vault value into its field. The
    /// host fills and never reads the value back; only the fill's
    /// `{ok}` answer is returned. Defaults to `evaluate` for hosts whose
    /// page boundary is a single script channel.
    async fn handoff(&self, script: &str) -> Result<String, String> {
        self.evaluate(script).await
    }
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
