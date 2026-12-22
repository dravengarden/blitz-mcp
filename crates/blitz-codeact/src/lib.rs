//! `CodeAct` for Rust: a typed, read-only SDK that a model calls from a program.
//!
//! This crate holds the parts that do not run anything: the registry, compact
//! help, argument validation and program checks. They follow the same
//! `conformance/codeact` vectors as the TypeScript package, so help text, errors
//! and catalog digests are equal in both languages for equal schemas.
//!
//! Checking a program gives a model fast and precise feedback. It is not a
//! security boundary; whatever runs the program must contain it.

mod budget;
mod declarations;
mod error;
mod help;
mod program;
mod registry;

pub use error::{CodeActError, CodeActFailure, FailureFields};
pub use help::HelpDocument;
pub use program::{Language, MAX_PROGRAM_BYTES};
pub use registry::{MethodFuture, Namespace, ReadMethod, Registry};
