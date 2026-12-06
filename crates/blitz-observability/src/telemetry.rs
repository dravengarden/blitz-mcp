use crate::TraceContext;
use blitz_protocol::{Error, Result, ToolCall, from_json, profile, to_json};
use opentelemetry::{
    Context as OtelContext, KeyValue,
    metrics::{Counter, Histogram, Meter},
    trace::{Span, SpanContext, SpanKind, Status, TraceContextExt, Tracer},
};
use rmcp::{
    ErrorData,
    model::{CallToolResponse, ErrorCode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant, SystemTime},
};
use tower::{Layer, Service};

macro_rules! dimension {
    ($name:ident, $doc:literal, $($variant:ident => $label:literal: $variant_doc:literal),+ $(,)?) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            $(
                #[doc = $variant_doc]
                #[serde(rename = $label)]
                $variant,
            )+
        }
        impl $name {
            /// Stable bounded label.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }
    };
}

dimension!(Method, "Bounded MCP method dimension.",
    ToolsCall => "tools/call": "Tool call.",
    ToolsList => "tools/list": "Tool listing.",
    ResourcesRead => "resources/read": "Resource read.",
    ResourcesList => "resources/list": "Resource listing.",
    Discover => "server/discover": "Server discovery.",
    SkillsList => "skills/list": "Skill listing.",
    SkillsGet => "skills/get": "Skill manifest read.",
    TasksGet => "tasks/get": "Task poll.",
    TasksUpdate => "tasks/update": "Task input.",
    TasksCancel => "tasks/cancel": "Task cancellation.",
    Listen => "subscriptions/listen": "Subscription.",
    Other => "other": "All other methods."
);
dimension!(Operation, "Bounded `GenAI` operation dimension.",
    ExecuteTool => "execute_tool": "Execute a tool.",
    Other => "other": "All other operations."
);
dimension!(ToolName, "Bounded example tool-name dimension.",
    Summarize => "summarize": "Summarization tool.",
    Lookup => "lookup": "Lookup tool.",
    Other => "other": "All other names."
);
dimension!(ErrorKind, "Bounded error classification.",
    InvalidArgument => "invalid_argument": "Invalid input.",
    PermissionDenied => "permission_denied": "Permission refusal.",
    Internal => "internal": "Internal failure.",
    Other => "other": "All other failures."
);
dimension!(Outcome, "Bounded request outcome.",
    Ok => "ok": "Successful request.",
    Error => "error": "Failed request.",
    Cancelled => "cancelled": "Cancelled request."
);

/// Exportable attributes. Only these finite enum dimensions may reach sinks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetryAttributes {
    /// Bounded RPC method.
    #[serde(rename = "mcp.method.name")]
    pub method: Method,
    /// Optional `GenAI` operation.
    #[serde(
        rename = "gen_ai.operation.name",
        skip_serializing_if = "Option::is_none"
    )]
    pub operation: Option<Operation>,
    /// Optional bounded tool classification.
    #[serde(rename = "gen_ai.tool.name", skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolName>,
    /// Optional bounded error class.
    #[serde(rename = "error.type", skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorKind>,
    /// Bounded outcome.
    #[serde(rename = "blitz.outcome")]
    pub outcome: Outcome,
}

impl TelemetryAttributes {
    /// Project application observations into the finite enum allowlist.
    /// Unknown optional values become other; unrelated fields are dropped.
    ///
    /// # Errors
    /// Rejects missing mandatory dimensions or an invalid outcome.
    pub fn project(input: &Value) -> Result<Self> {
        let invalid = Error::new("invalid_telemetry");
        let method = input.get("mcp.method.name").ok_or(invalid)?;
        let outcome = input.get("blitz.outcome").ok_or(invalid)?;
        let attrs = Self {
            method: from_json(method.clone()).unwrap_or(Method::Other),
            operation: input
                .get("gen_ai.operation.name")
                .map(|value| from_json(value.clone()).unwrap_or(Operation::Other)),
            tool: input
                .get("gen_ai.tool.name")
                .map(|value| from_json(value.clone()).unwrap_or(ToolName::Other)),
            error: input
                .get("error.type")
                .map(|value| from_json(value.clone()).unwrap_or(ErrorKind::Other)),
            outcome: from_json(outcome.clone()).map_err(|_| invalid)?,
        };
        profile::check("observability", "TelemetryAttributes", &to_json(&attrs)?)?;
        Ok(attrs)
    }

    /// Convert to OpenTelemetry attributes. No arbitrary string can enter.
    #[must_use]
    pub fn key_values(self) -> Vec<KeyValue> {
        let mut attrs = vec![
            KeyValue::new("mcp.method.name", self.method.as_str()),
            KeyValue::new("blitz.outcome", self.outcome.as_str()),
        ];
        if let Some(operation) = self.operation {
            attrs.push(KeyValue::new("gen_ai.operation.name", operation.as_str()));
        }
        if let Some(tool) = self.tool {
            attrs.push(KeyValue::new("gen_ai.tool.name", tool.as_str()));
        }
        if let Some(error) = self.error {
            attrs.push(KeyValue::new("error.type", error.as_str()));
        }
        attrs
    }
}

/// Non-identifying timing measurement for one request.
#[derive(Clone, Copy)]
pub struct Timing {
    /// Wall clock span start.
    pub start: SystemTime,
    /// Elapsed monotonic duration.
    pub duration: Duration,
}

/// A pluggable sink receiving only bounded dimensions, timing and an optional
/// OpenTelemetry remote span context. No application payload or baggage.
pub trait TelemetrySink: Send + Sync {
    /// Record a finished RPC.
    fn record(&self, attributes: TelemetryAttributes, timing: Timing, parent: Option<&SpanContext>);
}

/// OpenTelemetry sink using a caller-supplied tracer and meter. The caller
/// owns the provider, exporter, sampling policy and instrument lifecycle.
pub struct OpenTelemetrySink<T> {
    tracer: T,
    duration: Histogram<f64>,
    count: Counter<u64>,
}

impl<T: Tracer> OpenTelemetrySink<T> {
    /// Create bounded instruments for MCP request duration/count.
    pub fn new(tracer: T, meter: &Meter) -> Self {
        Self {
            tracer,
            duration: meter
                .f64_histogram("mcp.server.operation.duration")
                .with_unit("s")
                .build(),
            count: meter.u64_counter("blitz.mcp.requests").build(),
        }
    }
}

impl<T: Tracer + Send + Sync> TelemetrySink for OpenTelemetrySink<T> {
    fn record(
        &self,
        attributes: TelemetryAttributes,
        timing: Timing,
        parent: Option<&SpanContext>,
    ) {
        let values = attributes.key_values();
        let parent = parent.map_or_else(OtelContext::new, |span| {
            OtelContext::new().with_remote_span_context(span.clone())
        });
        let mut span = self
            .tracer
            .span_builder(format!("mcp {}", attributes.method.as_str()))
            .with_start_time(timing.start)
            .with_kind(SpanKind::Server)
            .with_attributes(values.clone())
            .start_with_context(&self.tracer, &parent);
        if attributes.outcome == Outcome::Error {
            span.set_status(Status::error("error"));
        }
        span.end_with_timestamp(timing.start + timing.duration);
        self.duration.record(timing.duration.as_secs_f64(), &values);
        self.count.add(1, &values);
    }
}

struct Observation {
    attributes: TelemetryAttributes,
    start: SystemTime,
    instant: Instant,
    parent: Option<SpanContext>,
    sink: Arc<dyn TelemetrySink>,
}

impl Drop for Observation {
    fn drop(&mut self) {
        self.sink.record(
            self.attributes,
            Timing {
                start: self.start,
                duration: self.instant.elapsed(),
            },
            self.parent.as_ref(),
        );
    }
}

/// Tower instrumentation layer around SDK tool-call services. Dropped
/// futures are recorded as cancelled without exposing cancellation reasons.
#[derive(Clone)]
pub struct TelemetryLayer {
    sink: Arc<dyn TelemetrySink>,
}

impl TelemetryLayer {
    /// Use a caller-owned bounded telemetry sink.
    #[must_use]
    pub fn new(sink: Arc<dyn TelemetrySink>) -> Self {
        Self { sink }
    }
}

impl<S> Layer<S> for TelemetryLayer {
    type Service = TelemetryService<S>;
    fn layer(&self, inner: S) -> Self::Service {
        TelemetryService {
            inner,
            sink: Arc::clone(&self.sink),
        }
    }
}

/// Tower service produced by [`TelemetryLayer`].
#[derive(Clone)]
pub struct TelemetryService<S> {
    inner: S,
    sink: Arc<dyn TelemetrySink>,
}

impl<S> Service<ToolCall> for TelemetryService<S>
where
    S: Service<ToolCall, Response = CallToolResponse, Error = ErrorData>,
    S::Future: Send + 'static,
{
    type Response = CallToolResponse;
    type Error = ErrorData;
    type Future =
        Pin<Box<dyn Future<Output = std::result::Result<CallToolResponse, ErrorData>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<std::result::Result<(), ErrorData>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: ToolCall) -> Self::Future {
        let trace = to_json(&request.context.meta)
            .and_then(|meta| TraceContext::extract(&meta))
            .and_then(|trace| trace.as_ref().map(TraceContext::span_context).transpose());
        let parent = match trace {
            Ok(parent) => parent,
            Err(error) => return Box::pin(async move { Err(error.into()) }),
        };
        let attributes = TelemetryAttributes {
            method: Method::ToolsCall,
            operation: Some(Operation::ExecuteTool),
            tool: Some(from_json(json!(request.params.name)).unwrap_or(ToolName::Other)),
            error: None,
            outcome: Outcome::Cancelled,
        };
        let mut observation = Observation {
            attributes,
            start: SystemTime::now(),
            instant: Instant::now(),
            parent,
            sink: Arc::clone(&self.sink),
        };
        let future = self.inner.call(request);
        Box::pin(async move {
            let response = future.await;
            match &response {
                Ok(CallToolResponse::Complete(result)) if result.is_error == Some(true) => {
                    observation.attributes.outcome = Outcome::Error;
                    observation.attributes.error = Some(ErrorKind::Other);
                }
                Ok(_) => observation.attributes.outcome = Outcome::Ok,
                Err(error) => {
                    observation.attributes.outcome = Outcome::Error;
                    observation.attributes.error = Some(match error.code {
                        ErrorCode::INVALID_PARAMS | ErrorCode::INVALID_REQUEST => {
                            ErrorKind::InvalidArgument
                        }
                        ErrorCode::INTERNAL_ERROR => ErrorKind::Internal,
                        _ => ErrorKind::Other,
                    });
                }
            }
            drop(observation);
            response
        })
    }
}
