/**
 * Opt-in building blocks for a host that fronts local MCP servers: static
 * discovery, operator classification, scoped visibility, bounded results and
 * idle process management. Not loaded by the default `blitz-mcp` entrypoint.
 */
export * from "./discovery-cache.js";
export * from "./policy.js";
export * from "./reaper.js";
