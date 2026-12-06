//! Stateless SDK client composition: discovery, caching, verified Skills,
//! resource links, subscriptions, MRTR, tasks and trace propagation.
//!
//! A client instance is bound to one endpoint and authorization context.
//! Transport authentication is supplied by the host. No automatic fallback,
//! browser interaction or approval of changed skill content happens here.

mod client;
mod options;

#[cfg(feature = "experimental-2027-03-30")]
pub mod experimental;

pub use client::{Client, SkillRefresh, SubscriptionStream};
pub use options::{ClientError, ClientOptions, Result};
pub use rmcp;
