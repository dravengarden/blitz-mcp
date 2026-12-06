use blitz_protocol::{Error, ResourceUri, Result, SubscriptionId, to_json};
use rmcp::{ErrorData, model::SubscriptionFilter, service::SubscriptionContext};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// Standard subscription notifications supported by the hub.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method")]
pub enum SubscriptionEvent {
    /// Tools available to the caller changed.
    #[serde(rename = "notifications/tools/list_changed")]
    ToolsListChanged,
    /// Prompts available to the caller changed.
    #[serde(rename = "notifications/prompts/list_changed")]
    PromptsListChanged,
    /// Resources available to the caller changed.
    #[serde(rename = "notifications/resources/list_changed")]
    ResourcesListChanged,
    /// A subscribed resource was updated.
    #[serde(rename = "notifications/resources/updated")]
    ResourceUpdated {
        /// Updated resource URI.
        uri: ResourceUri,
    },
}

/// Accepted notification filters bound to the original request ID.
#[derive(Clone)]
pub struct SubscriptionPlan {
    id: SubscriptionId,
    accepted: SubscriptionFilter,
}

impl SubscriptionPlan {
    /// Intersect requested and supported filters before acknowledging.
    #[must_use]
    pub fn new(
        id: SubscriptionId,
        requested: &SubscriptionFilter,
        supported: &SubscriptionFilter,
    ) -> Self {
        Self {
            id,
            accepted: requested.intersection(supported),
        }
    }

    /// Accepted filter, with unsupported categories and URIs removed.
    #[must_use]
    pub const fn filter(&self) -> &SubscriptionFilter {
        &self.accepted
    }

    /// Construct the first wire notification of the stream.
    #[must_use]
    pub fn acknowledgement(&self) -> Value {
        json!({
            "jsonrpc":"2.0",
            "method":"notifications/subscriptions/acknowledged",
            "params":{"notifications":self.accepted,"_meta":{"io.modelcontextprotocol/subscriptionId":self.id}}
        })
    }

    /// Whether this event matches the acknowledged subscription filter.
    #[must_use]
    pub fn accepts(&self, event: &SubscriptionEvent) -> bool {
        accepts(&self.accepted, event)
    }

    /// Project a matching event into a standalone notification frame, using
    /// the stream's ID rather than accepting arbitrary metadata from publishers.
    ///
    /// # Errors
    /// Returns an error if serialization fails.
    pub fn notification(&self, event: &SubscriptionEvent) -> Result<Option<Value>> {
        if !self.accepts(event) {
            return Ok(None);
        }
        let wire = to_json(event)?;
        let mut notification = json!({
            "jsonrpc":"2.0","method":wire["method"],
            "params":{"_meta":{"io.modelcontextprotocol/subscriptionId":self.id}}
        });
        if let SubscriptionEvent::ResourceUpdated { uri } = event {
            notification["params"]["uri"] = json!(uri);
        }
        Ok(Some(notification))
    }
}

fn accepts(filter: &SubscriptionFilter, event: &SubscriptionEvent) -> bool {
    match event {
        SubscriptionEvent::ToolsListChanged => filter.tools_list_changed == Some(true),
        SubscriptionEvent::PromptsListChanged => filter.prompts_list_changed == Some(true),
        SubscriptionEvent::ResourcesListChanged => filter.resources_list_changed == Some(true),
        SubscriptionEvent::ResourceUpdated { uri } => filter
            .resource_subscriptions
            .as_ref()
            .is_some_and(|uris| uris.iter().any(|accepted| accepted == uri.as_str())),
    }
}

/// Explicit visibility policy for an event, separate from its URI filter.
#[derive(Clone)]
pub enum SubscriptionAudience {
    /// All authorization contexts.
    Public,
    /// Only the indicated authenticated authorization context.
    Private(String),
}

impl SubscriptionAudience {
    fn permits(&self, principal: &str) -> bool {
        match self {
            Self::Public => true,
            Self::Private(owner) => owner == principal,
        }
    }
}

/// Bounded broadcast hub for subscription events. The SDK writes the
/// acknowledgement and final complete result, and stamps the subscription ID
/// on each sink notification.
#[derive(Clone)]
pub struct SubscriptionHub {
    supported: SubscriptionFilter,
    sender: broadcast::Sender<(SubscriptionEvent, SubscriptionAudience)>,
}

impl SubscriptionHub {
    /// Configure supported categories and finite buffered event capacity.
    ///
    /// # Errors
    /// Rejects zero or unreasonable capacity.
    pub fn new(supported: SubscriptionFilter, capacity: usize) -> Result<Self> {
        if capacity == 0 || capacity > 65_536 {
            return Err(Error::new("size_limit"));
        }
        let (sender, _) = broadcast::channel(capacity);
        Ok(Self { supported, sender })
    }

    /// Delegate the SDK `accepted_subscription_filter` hook to this helper.
    #[must_use]
    pub fn accepted(&self, requested: &SubscriptionFilter) -> SubscriptionFilter {
        requested.intersection(&self.supported)
    }

    /// Publish an event with its trusted audience; returns the number of
    /// currently attached receivers (not necessarily authorized recipients).
    #[must_use]
    pub fn publish(&self, event: SubscriptionEvent, audience: SubscriptionAudience) -> usize {
        self.sender.send((event, audience)).unwrap_or(0)
    }

    /// Drive one SDK subscription after its acknowledgement, until cancelled.
    /// Slow consumers are refused instead of silently missing updates. The
    /// host supplies the authenticated principal, not request metadata.
    ///
    /// # Errors
    /// Returns an SDK error when the event buffer overflows or the stream fails.
    pub async fn listen(
        &self,
        context: SubscriptionContext,
        principal: &str,
    ) -> std::result::Result<(), ErrorData> {
        let mut receiver = self.sender.subscribe();
        let filter = context.accepted().clone();
        let sink = context.sink();
        loop {
            tokio::select! {
                () = context.cancelled() => return Ok(()),
                message = receiver.recv() => {
                    let (event, audience) = match message {
                        Ok(event) => event,
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                        Err(broadcast::error::RecvError::Lagged(_)) => return Err(ErrorData::internal_error("subscription capacity exceeded", None)),
                    };
                    if !audience.permits(principal) || !accepts(&filter, &event) { continue; }
                    let sent = match event {
                        SubscriptionEvent::ToolsListChanged => sink.notify_tool_list_changed().await,
                        SubscriptionEvent::PromptsListChanged => sink.notify_prompt_list_changed().await,
                        SubscriptionEvent::ResourcesListChanged => sink.notify_resource_list_changed().await,
                        SubscriptionEvent::ResourceUpdated {uri} => sink.notify_resource_updated(uri.into_string()).await,
                    };
                    if sent.is_err() { return Err(ErrorData::internal_error("subscription closed", None)); }
                }
            }
        }
    }
}
