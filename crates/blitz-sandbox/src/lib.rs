//! Blitz program sandbox (P1, in progress).
//!
//! - [`supervisor`]: independent run supervisor over a delegated cgroup v2
//!   subtree (sole launch authority, monotonic deadline, single verdict).
//! - [`runtime`]: TS stripping and workerd execution inside bubblewrap with
//!   egress denied; startup self-checks; production mode fails closed.
//! - [`broker`]: HMAC-authenticated broker endpoint using the core's strict
//!   ingress, call-id and budget rules.
//!
//! - [`seccomp`]: the seccomp-BPF denylist every sandboxed process runs
//!   under; the runtime verifies it is in force before production use.

#![deny(unsafe_code)]

pub mod b64;
pub mod broker;
pub mod pool;
pub mod runtime;
pub mod seccomp;
pub mod supervisor;
