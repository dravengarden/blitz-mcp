//! SEP-414 W3C trace context and bounded MCP/GenAI telemetry.
//!
//! Carrier data is kept separate from span attributes and metric dimensions.
//! No tool arguments, result bodies, URI strings or error descriptions are
//! sent to telemetry sinks.

mod telemetry;
mod trace;

pub use telemetry::{
    ErrorKind, Method, OpenTelemetrySink, Operation, Outcome, TelemetryAttributes, TelemetryLayer,
    TelemetryService, TelemetrySink, Timing, ToolName,
};
pub use trace::TraceContext;

/// OpenTelemetry remote-parent type used by telemetry sinks.
pub use opentelemetry::trace::SpanContext;
