#![doc = include_str!("../README.md")]
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

mod client;
mod disk;
mod entry;
mod init;
mod keeper;
mod seccomp;
mod spec;
mod wire;

pub use client::{Error, Sandbox};
pub use entry::dispatch;
pub use spec::{Exec, Limits, Mount, Outcome, Output, Spec, State};
