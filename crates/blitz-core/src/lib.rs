//! Blitz trusted core building blocks: raw-ingress validation and digests,
//! the authenticated frame protocol, run budgets, and write/receipt state
//! machines.

#![forbid(unsafe_code)]

pub mod budget;
pub mod dispatch;
pub mod frame;
pub mod ingress;
pub mod writes;
