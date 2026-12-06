//! Trace carriers and telemetry dimensions remain separate.

use blitz_observability::{
    OpenTelemetrySink, TelemetryAttributes, TelemetrySink, Timing, TraceContext,
};
use blitz_protocol::{request_meta, to_json};
use rmcp::model::{ClientCapabilities, Implementation};
use serde_json::json;
use std::time::{Duration, SystemTime};

#[test]
fn trace_and_export_are_data_minimized() {
    let trace = TraceContext::extract(&json!({"traceparent":"00-11111111111111111111111111111111-2222222222222222-01","tracestate":"sample=test","baggage":"sample.region=test"})).unwrap().unwrap();
    let mut meta = request_meta(
        Implementation::new("sample", "1"),
        ClientCapabilities::default(),
    );
    trace.inject(&mut meta).unwrap();
    assert_eq!(to_json(&meta).unwrap()["baggage"], "sample.region=test");
    let attrs = TelemetryAttributes::project(&json!({"mcp.method.name":"synthetic/unknown","blitz.outcome":"ok","gen_ai.tool.name":"synthetic","arguments":{"note":"sample"},"baggage":"sample.region=test"})).unwrap();
    assert_eq!(
        to_json(&attrs).unwrap(),
        json!({"mcp.method.name":"other","blitz.outcome":"ok","gen_ai.tool.name":"other"})
    );
    let tracer = opentelemetry::global::tracer("blitz-test");
    let meter = opentelemetry::global::meter("blitz-test");
    let sink = OpenTelemetrySink::new(tracer, &meter);
    sink.record(
        attrs,
        Timing {
            start: SystemTime::now(),
            duration: Duration::from_millis(1),
        },
        Some(&trace.span_context().unwrap()),
    );
}
