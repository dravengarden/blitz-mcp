/**
 * CodeAct for any JavaScript host, such as workerd: registry, help and supervision
 * without Node's `vm`, `module` or `worker_threads`. Programs are JavaScript. The only
 * Node module it needs is `node:crypto`. Use it with `blitz-mcp/codeact/quickjs`.
 */
export {
  CodeActError,
  codeActFailureSchema,
  failure,
  type CodeActErrorCode,
  type CodeActFailure,
} from "./errors.js";
export { help, type HelpDocument, type HelpResult } from "./help.js";
export { PROGRAM_FILENAME, wrapProgram } from "./wrap.js";
export type {
  PreparedProgram,
  ProgramLanguage,
  ProgramSource,
  ProgramSymbols,
  CheckedProgram,
} from "./scan.js";
export {
  readMethod,
  type CallContext,
  type InvokeResult,
  type NamespaceDefinition,
  type ReadMethod,
  type ReadMethodDefinition,
  type RegistryOptions,
} from "./registry.js";
export type { CodeActRunner, RunnerRequest, RunnerResult } from "./runner.js";
export {
  DEFAULT_CODEACT_LIMITS,
  scanChecker,
  type CheckRequest,
  type CodeActCall,
  type CodeActEngineOptions,
  type CodeActLimits,
  type CodeActOutcome,
  type CodeActRequest,
  type ProgramChecker,
} from "./engine.js";
export { CodeActEngine } from "./engine.js";
export { NamespaceRegistry } from "./registry.js";
