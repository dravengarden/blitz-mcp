//! `CodeAct` for Rust: a typed, read-only SDK that a model calls from a program.
//!
//! - [`Registry`] holds the SDK, its compact help and the program checks.
//! - [`CodeActEngine`] admits and supervises programs.
//! - [`Runner`] is the execution boundary; [`NodeRunner`] is the default one
//!   and [`BwrapSandbox`] contains it on Linux.
//! - [`CodeAct`] is the MCP tool, with large results stored as resources.
//!
//! The crate follows the same `conformance/codeact` vectors as the TypeScript
//! package, so help text, errors and catalog digests are equal in both languages
//! for equal schemas.
//!
//! ```no_run
//! use blitz_codeact::{
//!     CodeAct, CodeActEngine, CodeActError, CodeActLimits, CodeActOverflow, Namespace,
//!     NodeRunner, ReadMethod, Registry,
//! };
//! use schemars::JsonSchema;
//! use serde::Deserialize;
//!
//! #[derive(Deserialize, JsonSchema)]
//! struct Search {
//!     query: String,
//! }
//!
//! # fn main() -> Result<(), blitz_protocol::Error> {
//! let search = ReadMethod::new(
//!     "Search notes",
//!     r#"return await sdk.notes.search({ query: "plan" })"#,
//!     |input: Search, _user: String| async move { Ok::<_, CodeActError>(vec![input.query]) },
//! )?;
//! let notes = Namespace::new("Notes of the user").method("search", search);
//! let engine = CodeActEngine::new(
//!     Registry::new("sdk", [("notes", notes)])?,
//!     NodeRunner::new("/usr/bin/node")?,
//!     CodeActLimits::default(),
//! )?;
//! // List `CodeAct::<String>::tool(name, description)` and forward its calls to
//! // `CodeAct::call`. Share one instance across requests.
//! let codeact = CodeAct::new(engine, CodeActOverflow::InlineBounded)?;
//! # Ok(())
//! # }
//! ```
//!
//! Checking a program gives a model fast and precise feedback. It is not a
//! security boundary; the runner must contain the program.

mod budget;
#[cfg(unix)]
mod bwrap;
mod declarations;
mod engine;
mod error;
mod help;
#[cfg(unix)]
mod node;
mod program;
mod registry;
mod runner;
mod tool;

#[cfg(unix)]
pub use bwrap::{BwrapSandbox, CgroupLimits};
pub use engine::{CodeActEngine, CodeActLimits};
pub use error::{CodeActError, CodeActFailure, FailureFields};
pub use help::HelpDocument;
#[cfg(unix)]
pub use node::NodeRunner;
pub use program::{Language, MAX_PROGRAM_BYTES};
pub use registry::{MethodFuture, Namespace, ReadMethod, Registry};
pub use runner::{Runner, RunnerError, RunnerFuture, RunnerRequest, Sdk, SdkResult};
pub use tool::{CodeAct, CodeActOverflow, CodeActRequest, failure_result};
