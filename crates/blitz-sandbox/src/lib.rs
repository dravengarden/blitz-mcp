//! Blitz program sandbox (P1, in progress).
//!
//! - [`supervisor`]: independent run supervisor over a delegated cgroup v2
//!   subtree (sole launch authority, monotonic deadline, single verdict).
//! - [`runtime`]: TS stripping and workerd execution inside bubblewrap with
//!   egress denied; startup self-checks; production mode fails closed.
//! - [`broker`]: HMAC-authenticated broker endpoint using the core's strict
//!   ingress, call-id and budget rules.
//!
//! Not yet implemented: seccomp filtering (reported by the self-check; the
//! runtime therefore refuses production mode).

#![forbid(unsafe_code)]

pub mod b64;
pub mod broker;
pub mod runtime;
pub mod supervisor;
