//! Auth — what the engine presents to the machines it talks to (feature-inventory
//! §3.7, ARCHITECTURE §1). Two modes remain, both account-less:
//!
//! - **Runner** (a Cloud device — `{data_dir}/runner.json`, see [`crate::runner`]): a
//!   bearer minted by a signed `POST /runner/token`, cached and refreshed with a
//!   single-flight, cooldown and background loop. The one remaining hosted path, and it
//!   is provisioned, never signed in to.
//! - **Local**: no hosted session at all. [`EngineConfig::edge_token`] (dev),
//!   `ZERON_DIRECT_SYNC` and the paired-host book are the ways in, and each of them
//!   carries its own bearer; this type answers an empty state, which every consumer
//!   already treats as "there is no hosted session here".
//!
//! There is no WorkOS session, no organization and no `session.json` (ADR 0083,
//! issue #436 phase 4). What was `/auth/*` on the edge and the `AuthRpc` mutations
//! behind it are gone with it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use zeron_rpc::TokenError;

/// Refresh when the cached token has less than this much life left.
const TOKEN_SLACK: Duration = Duration::from_secs(30);
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const REFRESH_RETRY_BASE: Duration = Duration::from_secs(1);
/// A Cloud runner has nothing else to do until its first token, and a machine
/// just restored often loses its first outbound connection: try again soon,
/// and don't let one lost SYN hold a whole `HTTP_TIMEOUT`.
const RUNNER_RETRY_BASE: Duration = Duration::from_millis(250);
const RUNNER_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// DNS can recover without an OS path event. Keep polling even at the cap.
const REFRESH_RETRY_CAP: Duration = Duration::from_secs(5);
/// A runner whose key the edge rejected (device deleted/revoked) retries
/// this slowly: it stays dark, but recovers if the rejection was transient.
const RUNNER_REJECTED_RETRY: Duration = Duration::from_secs(60);

#[derive(Default)]
struct RefreshRetry {
    generation: u64,
    failures: u32,
    failure: Option<RefreshFailure>,
}

struct RefreshFailure {
    message: String,
    at: tokio::time::Instant,
    wall: std::time::SystemTime,
    delay: Duration,
}

impl RefreshFailure {
    fn remaining(&self) -> Duration {
        let wall = self.wall.elapsed().unwrap_or(Duration::ZERO);
        self.delay.saturating_sub(self.at.elapsed().max(wall))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------

/// One person, as the engine reports them. Only a Cloud runner answers one now:
/// its identity is provisioned by the edge that created the machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthUser {
    pub id: String,
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// AuthStatus stream payload. A local engine is [`AuthState::SignedOut`]:
/// nothing is signed in, and every client already reads that as "this machine's
/// own workspace" (`WorkspaceScope::Local`, ADR 0042/0083).
#[derive(Debug, Clone, PartialEq)]
pub enum AuthState {
    SignedOut,
    SignedIn {
        user: AuthUser,
        org_id: Option<String>,
    },
}

impl AuthState {
    pub fn is_signed_in(&self) -> bool {
        matches!(self, AuthState::SignedIn { .. })
    }

    pub fn org_id(&self) -> Option<&str> {
        match self {
            AuthState::SignedIn { org_id, .. } => org_id.as_deref(),
            AuthState::SignedOut => None,
        }
    }

    pub fn user(&self) -> Option<&AuthUser> {
        match self {
            AuthState::SignedIn { user, .. } => Some(user),
            AuthState::SignedOut => None,
        }
    }

    /// The proto wire twin — the one shape the engine emits over AuthStatus.
    pub fn to_proto(&self) -> zeron_proto::AuthState {
        match self {
            AuthState::SignedOut => zeron_proto::AuthState::SignedOut,
            AuthState::SignedIn { user, org_id } => zeron_proto::AuthState::SignedIn {
                user: zeron_proto::UserProfile {
                    id: user.id.clone(),
                    email: user.email.clone(),
                    name: user.name.clone(),
                },
                org_id: org_id.clone(),
            },
        }
    }
}

impl Serialize for AuthState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_proto().serialize(serializer)
    }
}

// ---------------------------------------------------------------------------
// Config + construction
// ---------------------------------------------------------------------------

/// What [`Auth`] is built from. `edge_url` and `data_dir` are where a Cloud
/// runner enrolls (its `runner.json` lives in `data_dir`).
#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub edge_url: String,
    pub data_dir: PathBuf,
    /// `ZERON_EDGE_TOKEN`: the bearer a development engine joins the hosted
    /// edge with. Not an account — an explicit credential a rig or an
    /// operator sets — and the only thing that makes a local engine
    /// [`WorkspaceScope::Development`](zeron_proto::WorkspaceScope).
    pub dev_bearer: Option<String>,
}

impl AuthConfig {
    pub fn new(edge_url: impl Into<String>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            edge_url: edge_url.into(),
            data_dir: data_dir.into(),
            dev_bearer: None,
        }
    }
}

struct AccessEntry {
    token: String,
    expires_at: tokio::time::Instant,
    wall_expires_at: Option<std::time::SystemTime>,
}

impl AccessEntry {
    fn fresh(token: String) -> Self {
        Self::with_ttl(token, Duration::from_secs(3600))
    }

    fn with_ttl(token: String, ttl: Duration) -> Self {
        let ttl = ttl.max(Duration::from_secs(1));
        Self {
            token,
            expires_at: tokio::time::Instant::now() + ttl,
            wall_expires_at: std::time::SystemTime::now().checked_add(ttl),
        }
    }

    /// Time left, by whichever clock aged more: a laptop asleep for an hour
    /// keeps its monotonic clock (tokio timers do), while the token's own
    /// wall-clock expiry has long passed.
    fn remaining(&self) -> Duration {
        let mono = self.expires_at.saturating_duration_since(tokio::time::Instant::now());
        match self.wall_expires_at {
            Some(wall) => {
                let wall = wall.duration_since(std::time::SystemTime::now()).unwrap_or(Duration::ZERO);
                mono.min(wall)
            }
            None => mono,
        }
    }
}

struct AuthInner {
    config: AuthConfig,
    http: reqwest::Client,
    state_tx: watch::Sender<AuthState>,
    token_tx: watch::Sender<u64>,
    access: Mutex<Option<AccessEntry>>,
    refresh_gate: tokio::sync::Mutex<()>,
    refresh_quiesced: AtomicBool,
    refresh_retry: Mutex<RefreshRetry>,
    retry_tx: watch::Sender<u64>,
    runner: Option<Arc<crate::runner::RunnerIdentity>>,
    runner_rejected: AtomicBool,
}

/// The auth service — cheap to clone by `Arc`.
#[derive(Clone)]
pub struct Auth {
    inner: Arc<AuthInner>,
}

impl Auth {
    /// A local engine: nothing is signed in, and nothing here can make it so.
    pub fn new(config: AuthConfig) -> Self {
        Self::assemble(config, AuthState::SignedOut, None)
    }

    /// Runner mode: a Cloud device authenticating with its enrolled key. The
    /// identity is fixed (`SignedIn{user: userId, org: orgId}`).
    pub fn new_runner(config: AuthConfig, identity: Arc<crate::runner::RunnerIdentity>) -> Self {
        let initial = AuthState::SignedIn {
            user: AuthUser {
                id: identity.user_id().to_string(),
                email: String::new(),
                name: None,
            },
            org_id: Some(identity.org_id().to_string()),
        };
        Self::assemble(config, initial, Some(identity))
    }

    fn assemble(
        config: AuthConfig,
        initial: AuthState,
        runner: Option<Arc<crate::runner::RunnerIdentity>>,
    ) -> Self {
        let (state_tx, _) = watch::channel(initial);
        let (token_tx, _) = watch::channel(0);
        let (retry_tx, _) = watch::channel(0);
        let mut http = reqwest::Client::builder().timeout(HTTP_TIMEOUT);
        if runner.is_some() {
            http = http.connect_timeout(RUNNER_CONNECT_TIMEOUT);
        }
        let http = http.build().unwrap_or_else(|_| reqwest::Client::new());
        Self {
            inner: Arc::new(AuthInner {
                config,
                http,
                state_tx,
                token_tx,
                access: Mutex::new(None),
                refresh_gate: tokio::sync::Mutex::new(()),
                refresh_quiesced: AtomicBool::new(false),
                refresh_retry: Mutex::new(RefreshRetry::default()),
                retry_tx,
                runner,
                runner_rejected: AtomicBool::new(false),
            }),
        }
    }

    /// Whether this is a Cloud runner (enrolled key, nothing signed in).
    pub fn is_runner(&self) -> bool {
        self.inner.runner.is_some()
    }

    /// The runner identity (signing key + ids), in runner mode.
    pub fn runner_identity(&self) -> Option<Arc<crate::runner::RunnerIdentity>> {
        self.inner.runner.clone()
    }

    fn runner_rejected(&self) -> bool {
        self.inner.runner_rejected.load(Ordering::SeqCst)
    }

    /// The edge a Cloud runner mints its bearer from.
    pub fn edge_url(&self) -> &str {
        &self.inner.config.edge_url
    }

    /// Live auth status (current value + changes).
    pub fn watch_state(&self) -> watch::Receiver<AuthState> {
        self.inner.state_tx.subscribe()
    }

    pub fn state(&self) -> AuthState {
        self.inner.state_tx.borrow().clone()
    }

    /// The signed-in user id — the identity that scopes a Cloud runner's
    /// workspace rooms (`ws3/{orgId}/{userId}`) and local storage
    /// (`orgs/{org}/{user}/`). `None` = a local engine, which scopes nothing
    /// that way.
    pub fn user_id(&self) -> Option<String> {
        self.inner.runner.as_ref().map(|r| r.user_id().to_string())
    }

    /// Whether this engine was given a development bearer (`ZERON_EDGE_TOKEN`)
    /// to join the hosted edge with.
    pub fn has_dev_bearer(&self) -> bool {
        self.inner.runner.is_none()
            && self
                .inner
                .config
                .dev_bearer
                .as_deref()
                .is_some_and(|token| !token.trim().is_empty())
    }

    /// Current bearer. A Cloud runner's `/runner/token` token, refreshed when
    /// it has under 30s left; a development engine's fixed bearer; nothing at
    /// all for a local one — `SignedOut`, which is what it is.
    pub async fn access_token(&self) -> Result<String, TokenError> {
        if self.inner.runner.is_none() {
            return match &self.inner.config.dev_bearer {
                Some(token) if !token.trim().is_empty() => Ok(token.clone()),
                _ => Err(TokenError::SignedOut),
            };
        }
        if let Some(entry) = &*lock(&self.inner.access)
            && entry.remaining() > TOKEN_SLACK
        {
            return Ok(entry.token.clone());
        }
        let result = self.refresh().await;
        if let Some(entry) = &*lock(&self.inner.access)
            && entry.remaining() > TOKEN_SLACK
        {
            return Ok(entry.token.clone());
        }
        match result {
            Ok(Some(token)) => Ok(token),
            // A definitive rejection (the edge deleted or revoked this
            // device's key) reads as signed out; everything else is the
            // network, and the retry loop owns it.
            _ if self.runner_rejected() => Err(TokenError::SignedOut),
            Ok(None) => Err(TokenError::TemporarilyUnavailable(
                "runner token unavailable".into(),
            )),
            Err(err) => Err(TokenError::TemporarilyUnavailable(err)),
        }
    }

    /// Allow one fresh attempt after a connectivity hint or an explicit Retry.
    /// Consumers still serialize on the refresh gate and share its outcome.
    pub fn retry_refresh(&self) {
        let mut retry = lock(&self.inner.refresh_retry);
        retry.generation = retry.generation.wrapping_add(1);
        retry.failures = 0;
        retry.failure = None;
        self.inner.retry_tx.send_replace(retry.generation);
    }

    /// Sleep-until-near-expiry refresh loop so long-lived dials (relay, rooms)
    /// always have a live token to present on reconnect. A no-op task on a local
    /// engine, which has no token to refresh.
    pub fn spawn_refresh_loop(&self) -> tokio::task::JoinHandle<()> {
        let auth = self.clone();
        tokio::spawn(async move {
            if auth.inner.runner.is_none() {
                return;
            }
            let mut state_rx = auth.watch_state();
            let mut wake = zeron_sync::wake::subscribe();
            let mut online = zeron_sync::wake::subscribe_online();
            let mut retry_rx = auth.inner.retry_tx.subscribe();
            loop {
                if !state_rx.borrow().is_signed_in() {
                    if state_rx.changed().await.is_err() {
                        return;
                    }
                    continue;
                }
                let remaining = lock(&auth.inner.access)
                    .as_ref()
                    .map(AccessEntry::remaining)
                    .unwrap_or(Duration::ZERO);
                let wait = remaining.saturating_sub(TOKEN_SLACK);
                if wait > Duration::ZERO {
                    // Re-evaluate at least once a minute rather than parking
                    // on one long timer: tokio timers ride the monotonic
                    // clock, which excludes system suspend — a laptop waking
                    // from sleep would otherwise wait the WHOLE original
                    // duration again before noticing the (wall-expired) token.
                    let wait = wait.min(Duration::from_secs(60));
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => { continue; }
                        changed = state_rx.changed() => {
                            if changed.is_err() { return; }
                            continue;
                        }
                        // Wake: the cached token is almost certainly
                        // wall-expired — refresh NOW so the reconnecting
                        // rooms/relays dial with live credentials instead of
                        // discovering staleness one 401 at a time.
                        _ = wake.recv() => {}
                    }
                }
                if auth.refresh().await.is_err() {
                    // A failed refresh is usually the network — retry the
                    // moment connectivity returns (online bus) instead of
                    // always waiting out the full pause.
                    while online.try_recv().is_ok() {}
                    let wait = lock(&auth.inner.refresh_retry)
                        .failure
                        .as_ref()
                        .map(RefreshFailure::remaining)
                        .unwrap_or(Duration::ZERO);
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = wake.recv() => { auth.retry_refresh(); }
                        _ = online.recv() => { auth.retry_refresh(); }
                        _ = retry_rx.changed() => {}
                    }
                }
            }
        })
    }

    /// Wait for an exchange already under way to finish (a shutdown must not
    /// cut a rotating token mid-flight).
    pub async fn quiesce_refresh(&self, limit: std::time::Duration) {
        self.inner.refresh_quiesced.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(limit, self.inner.refresh_gate.lock()).await;
    }

    /// Refresh the cached runner token. `Ok(None)` = nothing cached (a local
    /// engine, or an exchange that lost a race).
    async fn refresh(&self) -> Result<Option<String>, String> {
        let _gate = self.inner.refresh_gate.lock().await;
        if self.inner.refresh_quiesced.load(Ordering::SeqCst) {
            return Err("shutting down".into());
        }
        if let Some(entry) = &*lock(&self.inner.access)
            && entry.remaining() > TOKEN_SLACK
        {
            return Ok(Some(entry.token.clone()));
        }
        let Some(identity) = self.inner.runner.clone() else {
            return Ok(None);
        };
        match self.mint_runner_token(&identity).await {
            Ok((token, ttl)) => {
                *lock(&self.inner.access) = Some(AccessEntry::with_ttl(token.clone(), ttl));
                // (The epoch is read before the send: a `watch` borrow held
                // across `send_replace` deadlocks on its own write lock.)
                let epoch = self.inner.token_tx.borrow().wrapping_add(1);
                self.inner.token_tx.send_replace(epoch);
                lock(&self.inner.refresh_retry).failure = None;
                Ok(Some(token))
            }
            Err(message) => {
                let mut retry = lock(&self.inner.refresh_retry);
                retry.failures = retry.failures.saturating_add(1);
                // A machine just woken has a message waiting on this: the
                // first retry comes back in a quarter-second, not a whole one.
                let backoff =
                    RUNNER_RETRY_BASE.saturating_mul(1 << (retry.failures - 1).min(4));
                let jitter = Duration::from_millis(u64::from(uuid::Uuid::new_v4().as_bytes()[0]));
                let delay = if self.runner_rejected() {
                    RUNNER_REJECTED_RETRY
                } else {
                    (backoff + jitter).min(REFRESH_RETRY_CAP)
                };
                retry.failure = Some(RefreshFailure {
                    message: message.clone(),
                    at: tokio::time::Instant::now(),
                    wall: std::time::SystemTime::now(),
                    delay,
                });
                Err(message)
            }
        }
    }

    /// `POST {edge}/runner/token`, signed over
    /// `zeron-runner-token\n{orgId}\n{userId}\n{deviceId}\n{ts}`.
    async fn mint_runner_token(
        &self,
        identity: &crate::runner::RunnerIdentity,
    ) -> Result<(String, Duration), String> {
        /// `{accessToken, expiresAt}` (epoch ms), as the edge answers.
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RunnerToken {
            access_token: String,
            #[serde(default)]
            expires_at: Option<i64>,
        }
        let url = format!("{}/runner/token", identity.edge_url().trim_end_matches('/'));
        let reply = self
            .inner
            .http
            .post(&url)
            .json(&identity.token_request())
            .send()
            .await
            .map_err(|err| format!("couldn't reach the edge: {err}"))?;
        if !reply.status().is_success() {
            let status = reply.status();
            let body = reply.text().await.unwrap_or_default();
            if matches!(status.as_u16(), 401 | 403) {
                self.inner.runner_rejected.store(true, Ordering::SeqCst);
            }
            return Err(format!(
                "the edge refused this device's key ({status}){}",
                if body.trim().is_empty() {
                    String::new()
                } else {
                    format!(": {}", body.trim())
                }
            ));
        }
        let minted: RunnerToken = reply
            .json()
            .await
            .map_err(|err| format!("the edge's answer wasn't a token: {err}"))?;
        let ttl = minted
            .expires_at
            .map(|at| {
                let left = at - chrono::Utc::now().timestamp_millis();
                Duration::from_millis(left.max(1_000) as u64)
            })
            .unwrap_or(Duration::from_secs(3600));
        Ok((minted.access_token, ttl))
    }
}

/// The relay/room token seam: `Auth` IS a [`zeron_rpc::TokenSource`], so the
/// host relay and link cache always dial with a fresh bearer after refreshes.
#[async_trait::async_trait]
impl zeron_rpc::TokenSource for Auth {
    async fn token(&self) -> Result<String, TokenError> {
        self.access_token().await
    }

    fn subscribe(&self) -> Option<watch::Receiver<u64>> {
        Some(self.inner.token_tx.subscribe())
    }
}

/// Preview signaling's seam: the same bearer, its own error type.
#[async_trait::async_trait]
impl zeron_preview::signaling::TokenSource for Auth {
    async fn token(&self) -> anyhow::Result<String> {
        self.access_token().await.map_err(|err| anyhow::anyhow!(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_engine_is_signed_out_and_carries_no_bearer() {
        let dir = tempfile::tempdir().unwrap();
        let auth = Auth::new(AuthConfig::new("https://edge.invalid", dir.path()));
        assert!(matches!(auth.state(), AuthState::SignedOut));
        assert!(!auth.is_runner());
        assert!(auth.user_id().is_none());
        assert!(auth.runner_identity().is_none());
    }

    #[tokio::test]
    async fn a_local_engine_has_no_hosted_token() {
        let dir = tempfile::tempdir().unwrap();
        let auth = Auth::new(AuthConfig::new("https://edge.invalid", dir.path()));
        assert!(matches!(auth.access_token().await, Err(TokenError::SignedOut)));
    }

    #[test]
    fn access_entries_age_by_whichever_clock_is_further_along() {
        let entry = AccessEntry::with_ttl("t".into(), Duration::from_secs(60));
        assert!(entry.remaining() > Duration::from_secs(30));
        let expired = AccessEntry {
            token: "t".into(),
            expires_at: tokio::time::Instant::now() + Duration::from_secs(600),
            wall_expires_at: Some(std::time::SystemTime::now() - Duration::from_secs(1)),
        };
        assert_eq!(expired.remaining(), Duration::ZERO);
    }

    #[test]
    fn the_wire_state_is_the_proto_shape() {
        let signed_out = serde_json::to_value(AuthState::SignedOut).unwrap();
        assert_eq!(signed_out["state"], "signedOut");
        let signed_in = serde_json::to_value(AuthState::SignedIn {
            user: AuthUser {
                id: "u1".into(),
                email: "u@example.com".into(),
                name: None,
            },
            org_id: Some("o1".into()),
        })
        .unwrap();
        assert_eq!(signed_in["state"], "signedIn");
        assert_eq!(signed_in["orgId"], "o1");
    }
}
