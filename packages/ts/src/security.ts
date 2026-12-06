/**
 * Security building blocks for stateless MCP 2026-07-28: an OAuth 2.1
 * resource server (RFC 9728 metadata, RFC 8707 audience binding, step-up
 * scopes, RFC 9207 issuer checks, stable CIMD draft-00, decoded DPoP
 * binding and RFC 8693 token-exchange adapters), local SHA-256 lockfile
 * pinning, and a static CI auditor for tool/skill metadata and strict
 * schemas. Tokens are verified by host hooks; nothing here performs network
 * access, parses JWTs or logs credentials. Draft-03 CIMD handling is only
 * reachable via an explicitly supplied preview validator.
 */
export { SecurityError, type SecurityErrorReason } from "./security/common.js";
export * from "./security/oauth.js";
export * from "./security/cimd.js";
export * from "./security/dpop.js";
export * from "./security/token-exchange.js";
export * from "./security/lockfile.js";
export * from "./security/audit.js";
