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

/// Resolve a direct paired-host cache's host device id when it was unknown
/// at boot (host offline, or an older HostBook row with `device_id="host"`
/// and no `host_device_id`). Prefer the book's learnt id, then refresh from
/// the pinned authenticated `/direct/self` and persist the result.
async fn refresh_direct_device_id(
    links: &Arc<LinkCache>,
    peers: Option<&Arc<PeerLinks>>,
) -> Option<String> {
    if !links.is_direct() {
        return None;
    }
    let pairing = links.direct_pairing()?;
    if let Some(peers) = peers {
        let book = peers.book();
        if let Some(host) = book.hosts().into_iter().find(|host| host.pairing == pairing)
            && let Some(device) = host.host_device_id.or_else(|| {
                host.device_id.filter(|id| {
                    id != zeron_sync::direct::pairing::DEFAULT_DEVICE_ID
                })
            })
        {
            links.set_direct_device_id(&device);
            return Some(device);
        }
    }
    let parsed = zeron_sync::direct::Pairing::parse(&pairing).ok()?;
    let identity = crate::direct_hosts::direct_self(&parsed).await?;
    let host_device = identity.host_device_id.clone().or_else(|| {
        (identity.device_id != zeron_sync::direct::pairing::DEFAULT_DEVICE_ID)
            .then(|| identity.device_id.clone())
    })?;
    links.set_direct_device_id(&host_device);
    if let Some(peers) = peers {
        peers.record_identity(&pairing, &identity.device_id, Some(&host_device));
    }
    tracing::info!(
        device = %host_device,
        "direct cache: learnt paired host device id"
    );
    Some(host_device)
}

pub(crate) async fn resolve_remote_client(
    target: &str,
    links: Option<Arc<LinkCache>>,
    peers: Option<Arc<PeerLinks>>,
) -> Result<RemoteClient, RemoteClientError> {
    let mut failure: Option<(TransportKind, RpcError)> = None;

    // 1. Exact peer row: routing decisions use the exact device id.
    let tried_exact_peer = peers.as_ref().is_some_and(|links| links.has_peer(target));
    if tried_exact_peer && let Some(peers) = peers.as_ref() {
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

    // 2. The configured cache. A direct paired-host cache may not know its
    // host id yet (offline at boot / old book row): refresh it lazily before
    // deciding whether it serves this target.
    if let Some(links) = links.as_ref() {
        if links.is_direct() && !links.serves_device(target) {
            let _ = refresh_direct_device_id(links, peers.as_ref()).await;
        }
        if links.serves_device(target) {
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
    }

    // 3. Final fallback: unlearnt book rows, verified against the target id
    // through the pinned /direct/self identity. An exact peer row was already
    // tried in step 1: never dial it a second time, and never let this
    // fallback's "not a peer" mask a real cache/transport failure from step 2.
    if !tried_exact_peer
        && let Some(peers) = peers.as_ref().filter(|links| links.has_unlearnt())
    {
        match peers.client_learning(target).await {
            Ok(client) => {
                return Ok(RemoteClient {
                    client,
                    transport: RemoteTransport::PeerLinks(peers.clone()),
                });
            }
            Err(error) => {
                if failure.is_none() {
                    failure = Some((TransportKind::PeerLinks, error));
                }
            }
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
