//! Shared selection of the transport that reaches another device.
//!
//! Desktop engines can hold two kinds of links: a configured `LinkCache`
//! (the account edge, or a paired host's pinned direct server) and pinned
//! `PeerLinks` (approved engine peers). The RPC forwarder, the doc host's
//! upload/relay paths and `dial_device` all resolve the same way:
//!
//! 1. an exact peer row (`has_peer(target)`);
//! 2. the configured cache, but only when it actually serves this target
//!    (a direct paired-host cache serves only that host's device id);
//! 3. as a last resort, unlearnt `PeerLinks` rows identified through the
//!    pinned `/direct/self` answer (never the host's own viewer pairing).
//!
//! Every step falls through to the next when a transport is absent or fails,
//! and errors keep which transport failed so callers can distinguish "no road
//! exists" from "the road failed".

use std::sync::Arc;

use zeron_rpc::{LinkCache, RpcClient, RpcError};

use crate::peer_links::PeerLinks;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportKind {
    LinkCache,
    PeerLinks,
}

impl std::fmt::Display for TransportKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LinkCache => f.write_str("configured link cache"),
            Self::PeerLinks => f.write_str("peer link"),
        }
    }
}

#[derive(Debug)]
pub(crate) enum RemoteClientError {
    /// No configured transport serves this target (and no unlearnt peer row
    /// matched it).
    Unavailable { target: String },
    /// A transport serving this target was tried and failed.
    Failed {
        target: String,
        transport: TransportKind,
        error: RpcError,
    },
}

impl RemoteClientError {
    /// Map to the RPC error callers already know: no road is the historical
    /// `remote routing unavailable (offline)` word; a failed transport keeps
    /// its own error.
    pub fn into_rpc_error(self) -> RpcError {
        match self {
            Self::Unavailable { target } => RpcError::Failed(format!(
                "cannot reach device {target}: remote routing unavailable (offline)"
            )),
            Self::Failed { error, .. } => error,
        }
    }
}

impl std::fmt::Display for RemoteClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable { target } => write!(
                f,
                "cannot reach device {target}: remote routing unavailable (offline)"
            ),
            Self::Failed {
                target,
                transport,
                error,
            } => write!(f, "cannot reach device {target} via {transport}: {error}"),
        }
    }
}

impl std::error::Error for RemoteClientError {}

#[derive(Clone)]
pub(crate) enum RemoteTransport {
    LinkCache(Arc<LinkCache>),
    PeerLinks(Arc<PeerLinks>),
}

impl RemoteTransport {
    pub fn invalidate(&self, target: &str) {
        match self {
            Self::LinkCache(links) => links.invalidate(target),
            Self::PeerLinks(links) => links.invalidate(target),
        }
    }
}

pub(crate) struct RemoteClient {
    pub client: Arc<RpcClient>,
    pub transport: RemoteTransport,
}

pub(crate) async fn resolve_remote_client(
    target: &str,
    links: Option<Arc<LinkCache>>,
    peers: Option<Arc<PeerLinks>>,
) -> Result<RemoteClient, RemoteClientError> {
    let mut failure: Option<(TransportKind, RpcError)> = None;

    // 1. Exact peer row: routing decisions use the exact device id.
    if let Some(peers) = peers.as_ref().filter(|links| links.has_peer(target)) {
        match peers.client(target).await {
            Ok(client) => {
                return Ok(RemoteClient {
                    client,
                    transport: RemoteTransport::PeerLinks(peers.clone()),
                });
            }
            Err(error) => failure = Some((TransportKind::PeerLinks, error)),
        }
    }

    // 2. The configured cache, only if it serves this target. A direct
    // paired-host cache refuses other device ids instead of misrouting.
    if let Some(links) = links.as_ref().filter(|links| links.serves_device(target)) {
        match links.client(target).await {
            Ok(client) => {
                return Ok(RemoteClient {
                    client,
                    transport: RemoteTransport::LinkCache(links.clone()),
                });
            }
            Err(error) => failure = Some((TransportKind::LinkCache, error)),
        }
    }

    // 3. Final fallback: unlearnt book rows, verified against the target id
    // through the pinned /direct/self identity.
    if let Some(peers) = peers.as_ref().filter(|links| links.has_unlearnt()) {
        match peers.client_learning(target).await {
            Ok(client) => {
                return Ok(RemoteClient {
                    client,
                    transport: RemoteTransport::PeerLinks(peers.clone()),
                });
            }
            Err(error) => failure = Some((TransportKind::PeerLinks, error)),
        }
    }

    match failure {
        Some((transport, error)) => Err(RemoteClientError::Failed {
            target: target.to_owned(),
            transport,
            error,
        }),
        None => Err(RemoteClientError::Unavailable {
            target: target.to_owned(),
        }),
    }
}
