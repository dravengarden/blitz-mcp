//! Composable MCP resource routing, SEP-2549 caching and subscriptions.

mod cache;
mod overflow;
mod router;
mod subscriptions;

pub use cache::{CacheEntry, CacheHint};
pub use overflow::{
    MemoryOverflowStore, OverflowLayer, OverflowPayload, OverflowPolicy, OverflowService,
    OverflowStore,
};
pub use rmcp::model::{
    CacheScope, Resource, ResourceContents, ResourceTemplate, SubscriptionFilter,
};
pub use router::{
    ResolvedResource, ResourceGuard, ResourceRouter, RouteKind, TemplateBindings, expand_template,
    read_bounded,
};
pub use subscriptions::{
    SubscriptionAudience, SubscriptionEvent, SubscriptionHub, SubscriptionPlan,
};
