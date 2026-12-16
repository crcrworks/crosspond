//! Direct sync transport: the engine serves the chat2/relay protocol itself,
//! on its own TLS port, and `zeron-client` dials it by pairing string
//! (ADR 0038, `docs/adr/0038-direct-sync-the-engine-is-the-edge-for-paired-devices.md`).
//!
//! The edge stays exactly as it is. A direct host is another address that
//! speaks the same frames — nothing here forks the wire protocol, the sync
//! semantics (Loro updates, version vectors, idempotent imports, durable
//! outbox) or the client's reconnect/resync behavior:
//!
//! - [`pairing`]: cert/key material and the per-device bearer store under
//!   `<data dir>/direct/`, the pairing string
//!   (`crosspond-sync://host:port?token=…&pin=…&name=…`), and the pinned
//!   rustls/reqwest configs the client half uses.
//! - [`server`]: the TLS listener, bearer auth, and path routing.
//! - [`rooms`]: the registry room (JSON text, same as `registry-room.ts`) and
//!   the per-chat rooms (binary chat2 frames, same as `chat-room.ts`).
//! - [`http`]: just enough HTTP/1.1 for the listener's non-upgrade half.

pub mod http;
pub mod pairing;
pub mod rooms;
pub mod server;

pub use pairing::{
    DeviceTokens, DirectIdentity, PairedDevice, Pairing, PinnedClientConfig, fingerprint_hex,
    pinned_client_config, pinned_http_client,
};
pub use rooms::{ChatJoinHandler, ChatRoom, DirectRooms, RegistryRoom};
pub use server::{DeviceWsHandler, DeviceWsRole, DirectServer, PairRequest, PeerSocket};
