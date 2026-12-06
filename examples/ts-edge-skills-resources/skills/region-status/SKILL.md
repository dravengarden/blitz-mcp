---
name: region-status
description: Read the synthetic regional service catalog and fetch a bounded bulletin.
license: Apache-2.0
---

# Regional status

1. Discover the server and call `region_status` with a supported region.
2. Read the returned `mem://edge/regions/...` URI over MCP, not HTTP.
3. Use resources/templates/list to discover alternate display units.
4. Summarize the region, status and observed delay. Do not treat these
   fixtures as live service information.

Load [the unit guide](references/units.md) only if you need to convert units.
