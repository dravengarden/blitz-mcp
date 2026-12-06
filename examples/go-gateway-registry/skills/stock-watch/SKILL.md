---
name: stock-watch
description: Observe the synthetic inventory resource and subscribe to revisions.
license: Apache-2.0
---
# Watch inventory

1. Read `mem://gateway/inventory` to obtain the current revision and quantity.
2. Listen for resource updates to that URI using `subscriptions/listen`.
3. Re-read after each correlated notification. Notifications are hints, not
   snapshots of the resource.
4. In this isolated demo, call `refresh_stock` to publish the next synthetic
   revision. Observe the gateway's rate limit instead of blindly retrying.

See [the inventory guide](references/inventory.md) for the resource format.
