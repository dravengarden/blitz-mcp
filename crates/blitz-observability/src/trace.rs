use blitz_protocol::{Error, Result, profile, to_json};
use opentelemetry::{
    Context,
    trace::{SpanContext, SpanId, TraceContextExt, TraceFlags, TraceId, TraceState},
};
use rmcp::model::RequestMetaObject;
use serde::Serialize;
use serde_json::{Map, Value};

/// Validated W3C version-00 trace carrier. Baggage is opaque propagation
/// data, not a source of identity or telemetry dimensions.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct TraceContext {
    traceparent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tracestate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baggage: Option<String>,
}

impl TraceContext {
    /// Extract and validate the three W3C keys, ignoring unrelated metadata.
    ///
    /// # Errors
    /// Rejects malformed trace IDs, missing traceparent when other carrier
    /// fields are present, oversized carriers or invalid tracestate.
    pub fn extract(meta: &Value) -> Result<Option<Self>> {
        let invalid = Error::new("invalid_trace_context");
        if !meta.is_object() {
            return Err(invalid);
        }
        let fields: Map<_, _> = ["traceparent", "tracestate", "baggage"]
            .into_iter()
            .filter_map(|key| meta.get(key).map(|value| (key.to_owned(), value.clone())))
            .collect();
        if fields.is_empty() {
            return Ok(None);
        }
        let carrier = Value::Object(fields);
        profile::check("observability", "TraceContext", &carrier).map_err(|_| invalid)?;
        let context = Self {
            traceparent: carrier["traceparent"].as_str().ok_or(invalid)?.to_owned(),
            tracestate: carrier["tracestate"].as_str().map(str::to_owned),
            baggage: carrier["baggage"].as_str().map(str::to_owned),
        };
        if context
            .baggage
            .as_ref()
            .is_some_and(|value| value.len() > 8192 || value.chars().any(char::is_control))
        {
            return Err(invalid);
        }
        context.span_context()?;
        Ok(Some(context))
    }

    /// The propagation carrier, with only traceparent/tracestate/baggage.
    ///
    /// # Errors
    /// Returns an error if serialization fails.
    pub fn as_json(&self) -> Result<Value> {
        to_json(self)
    }

    /// Inject into an SDK request without changing its other metadata.
    ///
    /// # Errors
    /// Rejects an invalid carrier.
    pub fn inject(&self, meta: &mut RequestMetaObject) -> Result<()> {
        let carrier = self.as_json()?;
        profile::check("observability", "TraceContext", &carrier)?;
        self.span_context()?;
        for key in ["traceparent", "tracestate", "baggage"] {
            meta.remove(key);
            if let Some(value) = carrier.get(key) {
                meta.insert(key.into(), value.clone());
            }
        }
        Ok(())
    }

    /// Convert to OpenTelemetry's remote span context, excluding baggage.
    ///
    /// # Errors
    /// Rejects invalid trace IDs, flags or tracestate.
    pub fn span_context(&self) -> Result<SpanContext> {
        let invalid = Error::new("invalid_trace_context");
        let mut parts = self.traceparent.split('-');
        if parts.next() != Some("00") {
            return Err(invalid);
        }
        let trace_id = TraceId::from_hex(parts.next().ok_or(invalid)?).map_err(|_| invalid)?;
        let span_id = SpanId::from_hex(parts.next().ok_or(invalid)?).map_err(|_| invalid)?;
        let flags = u8::from_str_radix(parts.next().ok_or(invalid)?, 16).map_err(|_| invalid)?;
        if parts.next().is_some() {
            return Err(invalid);
        }
        let trace_state = self
            .tracestate
            .as_deref()
            .map(str::parse::<TraceState>)
            .transpose()
            .map_err(|_| invalid)?
            .unwrap_or_default();
        let context =
            SpanContext::new(trace_id, span_id, TraceFlags::new(flags), true, trace_state);
        if !context.is_valid() {
            return Err(invalid);
        }
        Ok(context)
    }

    /// Build the remote parent context for application spans (no baggage).
    ///
    /// # Errors
    /// Rejects an invalid carrier.
    pub fn parent_context(&self) -> Result<Context> {
        Ok(Context::new().with_remote_span_context(self.span_context()?))
    }
}
