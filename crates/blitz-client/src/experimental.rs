//! Explicit preview client for draft 2027-03-30 requests.
//!
//! No released connection can be silently promoted. The SDK custom request
//! hook carries proposal-specific shapes and the caller chooses the schema
//! for each response. File transfers, interceptor execution and external
//! authorization are outside this adapter.

use crate::{ClientOptions, Result};
use blitz_protocol::{
    Error,
    experimental::{self, Negotiation},
    from_json, to_json,
};
use rmcp::{
    ClientHandler, ClientLifecycleMode, ClientServiceExt,
    model::{
        ClientCapabilities, ClientConfig, ClientRequest, CustomRequest, GetMeta, Implementation,
        ProtocolVersion,
    },
    service::{PeerRequestOptions, RoleClient, RunningService},
    transport::IntoTransport,
};
use serde_json::{Value, json};

struct PreviewHandler(ClientConfig);
impl ClientHandler for PreviewHandler {
    fn get_info(&self) -> ClientConfig {
        self.0.clone()
    }
}

/// A separately opted-in connection to a draft-speaking peer.
pub struct PreviewClient {
    running: RunningService<RoleClient, PreviewHandler>,
    negotiation: Negotiation,
    options: ClientOptions,
    config: ClientConfig,
}

impl PreviewClient {
    /// Discover using only the explicit draft revision and mutually supported
    /// capabilities. This is never called by the released Client.
    ///
    /// # Errors
    /// Rejects unsupported drafts, invalid capabilities or transport errors.
    pub async fn connect<T, E, A>(
        transport: T,
        options: ClientOptions,
        info: Implementation,
        requested: &[String],
    ) -> Result<Self>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let initial = Negotiation::select(true, requested, requested);
        let meta = initial.metadata(info.clone(), ClientCapabilities::default())?;
        let capabilities = meta
            .client_capabilities()
            .ok_or(Error::new("invalid_request_meta"))?;
        let version: ProtocolVersion = from_json(json!(experimental::VERSION))?;
        let mut config = ClientConfig::new(capabilities, info);
        config.protocol_version = version.clone();
        let running = tokio::time::timeout(
            options.timeout,
            PreviewHandler(config.clone()).serve_with_lifecycle(
                transport,
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![version],
                },
            ),
        )
        .await
        .map_err(|_| Error::new("timeout"))??;
        let peer = running.peer_info().ok_or(Error::new("invalid_discovery"))?;
        let supported: Vec<_> = peer
            .capabilities
            .extensions
            .as_ref()
            .into_iter()
            .flat_map(|extensions| extensions.keys().cloned())
            .collect();
        let negotiation = Negotiation::select(true, requested, &supported);
        Ok(Self {
            running,
            negotiation,
            options,
            config,
        })
    }

    /// Mutually opted-in extension identifiers.
    #[must_use]
    pub const fn negotiation(&self) -> &Negotiation {
        &self.negotiation
    }

    /// Send an explicitly negotiated draft RPC through the SDK extension
    /// hook and validate the proposed response schema before returning it.
    ///
    /// # Errors
    /// Rejects absent capabilities, incompatible method families, malformed
    /// metadata, oversized results, or failed requests.
    pub async fn request(
        &self,
        extension: &str,
        method: &str,
        params: Value,
        response_schema: &str,
    ) -> Result<Value> {
        self.negotiation.require(extension)?;
        let allowed = match extension {
            experimental::FILES => method == "tools/call" || method.starts_with("files/"),
            experimental::INTERCEPTORS => method.starts_with("interceptors/"),
            experimental::EVENTS => method.starts_with("events/"),
            experimental::VARIANTS => {
                matches!(method, "tools/list" | "tools/call" | "resources/list")
            }
            experimental::FILESYSTEMS => matches!(
                method,
                "resources/stat" | "resources/write" | "resources/delete"
            ),
            _ => false,
        };
        if !allowed || !params.is_object() {
            return Err(Error::new("unsupported").into());
        }
        let mut meta = self.negotiation.metadata(
            self.config.client_info.clone(),
            self.config.capabilities.clone(),
        )?;
        if let Some(extra) = params.get("_meta") {
            let extra = extra
                .as_object()
                .ok_or(Error::new("invalid_request_meta"))?;
            // Preserve opt-in draft selectors without allowing the caller to
            // override the negotiated revision or capability set.
            for (key, value) in extra {
                if !matches!(
                    key.as_str(),
                    "io.modelcontextprotocol/protocolVersion"
                        | "io.modelcontextprotocol/clientCapabilities"
                ) {
                    meta.insert(key.clone(), value.clone());
                }
            }
        }
        if let Some(trace) = &self.options.trace {
            trace.inject(&mut meta)?;
        }
        experimental::validate(
            "experimental/2027-03-30/core.schema.json#/$defs/RequestMetaObject",
            &to_json(&meta)?,
        )?;
        let mut request = ClientRequest::CustomRequest(CustomRequest::new(method, Some(params)));
        *request.get_meta_mut() = meta.clone();
        let response = self
            .running
            .send_request_with_option(
                request,
                PeerRequestOptions::with_timeout(self.options.timeout).with_meta(meta),
            )
            .await?
            .await_response()
            .await?;
        let value = to_json(&response)?;
        if blitz_protocol::compact_json(&value)?.len() > self.options.max_response_bytes {
            return Err(Error::new("size_limit").into());
        }
        experimental::validate(response_schema, &value)?;
        Ok(value)
    }

    /// Close the draft connection.
    ///
    /// # Errors
    /// Returns an error if SDK cleanup fails.
    pub async fn close(self) -> Result<()> {
        self.running
            .cancel()
            .await
            .map_err(|_| Error::new("shutdown"))?;
        Ok(())
    }
}
