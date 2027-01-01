//! GUI machines for agents (issue #412): a Linux micro VM per unit of work,
//! operated through the AT-SPI2 tree, seen through a screenshot only when the
//! look itself is the question.
//!
//! Read [`supervisor`] first: it owns the lifecycle and states what is
//! guaranteed. [`environment`] says what a machine is built from and why the
//! operation helper is injected rather than baked in. [`rfb`] and [`image`] are
//! the host's half of the display — the guest never runs a capture tool.
//!
//! The pieces here are deliberately free of engine types: the engine wires them
//! to a task or a thread and to the `desktop` MCP tool, and this crate stays
//! testable without one.

pub mod cache;
pub mod environment;
pub mod image;
pub mod input;
pub mod rfb;
pub mod runtime;
pub mod snapshot;
pub mod supervisor;

pub use environment::{
    CacheDecl, DesktopSettings, EnvironmentRecipe, Isolation, LaunchSpec, MountMode, NamedMount,
    Profile,
};
pub use image::{crop_and_shrink, image_block, to_png};
pub use rfb::{Framebuffer, RfbClient};
pub use runtime::{RuntimeStatus, VERSION as SMOLVM_VERSION};
pub use snapshot::{SnapshotMetadata, SnapshotStore};
pub use supervisor::{
    Desktop, DesktopError, ExecOutput, LiveFrame, LiveSession, MachineOptions, StartOptions, State,
    Supervisor, TICKET_TTL,
};
