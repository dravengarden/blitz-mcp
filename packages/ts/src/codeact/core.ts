/**
 * Transport-independent CodeAct for Node: registry, help, validation and supervision.
 * It imports neither the MCP SDK nor a runner, so a host with its own transport,
 * storage and containment can depend on this subpath alone. It adds TypeScript and
 * precise syntax errors to `blitz-mcp/codeact/portable`.
 */
import { programChecker } from "./checker.js";
import { CodeActEngine as PortableEngine, type CodeActEngineOptions } from "./engine.js";
import { prepareProgram } from "./program.js";
import { NamespaceRegistry as PortableRegistry, type RegistryOptions } from "./registry.js";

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
export { prepareProgram } from "./program.js";

/** Immutable namespace registry whose examples are parsed as TypeScript. */
export class NamespaceRegistry<C = undefined> extends PortableRegistry<C> {
  constructor(options: RegistryOptions<C>) {
    super({
      checkExample: (code, symbols) => prepareProgram({ code, language: "ts" }, symbols).ok,
      ...options,
    });
  }
}

/** Share one instance across stateless requests, so that its concurrency limit applies. */
export class CodeActEngine<C = undefined> extends PortableEngine<C> {
  constructor(options: CodeActEngineOptions<C>) {
    super({ checker: programChecker, ...options });
  }
}
