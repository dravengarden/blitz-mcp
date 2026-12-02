//! Top-level facade crate for **Blitz MCP**.
//!
//! Re-exports the four layered Blitz crates under ergonomic module aliases:
//!
//! - [`core`] (`blitz-core`): strict raw ingress, RFC 8785 digests, HMAC frame
//!   protocol, run budgets, and write/receipt state machines.
//! - [`manifest`] (`blitz-manifest`): manifest schema validation and TS
//!   declaration / help / SDK document generation.
//! - [`sandbox`] (`blitz-sandbox`): cgroup v2 supervisor, 3-isolate `workerd`
//!   + `esbuild` + `bwrap` + seccomp-BPF runtime, HMAC broker, and `RuntimePool`.
//! - [`server`] (`blitz-server`): `BlitzService`, `BlitzServer`, `SurfaceConfig`,
//!   `DirectTool`, and dual-era MCP JSON-RPC dispatch.

#![forbid(unsafe_code)]

pub use blitz_core as core;
pub use blitz_manifest as manifest;
pub use blitz_sandbox as sandbox;
pub use blitz_server as server;

pub use blitz_core::writes::{
    ClaimResult, ExecuteOutcome, MemoryReceiptStore, OperationId, ReceiptRecord, ReceiptStatus,
    ReceiptStore, WriteError, operation_fingerprint, validate_domain,
};
pub use blitz_manifest::Manifest;
pub use blitz_sandbox::broker::Grant;
#[cfg(feature = "rmcp")]
pub use blitz_server::BlitzServer;
pub use blitz_server::{
    ActionExecutor, BlitzService, GrantProvider, ReceiptResolver, RuntimeBackend, SurfaceConfig,
    WriteSessionFactory,
};
