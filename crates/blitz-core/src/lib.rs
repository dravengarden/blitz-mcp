//! Blitz trusted core building blocks (P1, in progress): raw-ingress
//! validation and digests, the authenticated frame protocol, and run budgets.

#![forbid(unsafe_code)]

pub mod budget;
pub mod frame;
pub mod ingress;
