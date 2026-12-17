import type { CallToolResult, Tool } from "@modelcontextprotocol/server";
import { canonicalJson, utf8Length, type Outcome } from "../types.js";

export type ToolEffect = "read" | "write";
export interface ToolRule {
  readonly effect: ToolEffect;
  /** Every listed scope is required. An empty list makes the tool unavailable. */
  readonly scopes: readonly string[];
}
export interface ClassifiedTool {
  readonly tool: Tool;
  readonly effect: ToolEffect;
}
export type AccessDenial = "empty_scope" | "not_visible" | "wrong_effect";

/**
 * Operator-declared tool classification. A server's own annotations are hints
 * from the party being classified and are never consulted.
 */
export class ToolPolicy {
  readonly #rules: ReadonlyMap<string, ToolRule>;

  constructor(rules: Readonly<Record<string, ToolRule>>) {
    this.#rules = new Map(
      Object.entries(rules).map(([name, { effect, scopes }]) => {
        if (!name || (effect !== "read" && effect !== "write"))
          throw new TypeError("Invalid broker tool rule");
        if (!Array.isArray(scopes) || scopes.some((scope) => typeof scope !== "string" || !scope))
          throw new TypeError("Invalid broker tool scope");
        return [name, { effect, scopes: [...scopes] }];
      }),
    );
  }

  #visible(name: string, granted: ReadonlySet<string>): ToolRule | undefined {
    const rule = this.#rules.get(name);
    return rule?.scopes.length && rule.scopes.every((scope) => granted.has(scope))
      ? rule
      : undefined;
  }

  /** Unclassified tools and empty grants yield nothing. Optionally keep one effect only. */
  visible(
    tools: readonly Tool[],
    grantedScopes: readonly string[],
    effect?: ToolEffect,
  ): ClassifiedTool[] {
    const granted = new Set(grantedScopes);
    return tools.flatMap((tool) => {
      const rule = this.#visible(tool.name, granted);
      return rule && (effect === undefined || rule.effect === effect)
        ? [{ tool, effect: rule.effect }]
        : [];
    });
  }

  /**
   * Check a call on a surface that accepts exactly one effect. Unknown,
   * unclassified and out-of-scope tools are deliberately indistinguishable.
   */
  authorize(
    tools: readonly Tool[],
    name: string,
    grantedScopes: readonly string[],
    effect: ToolEffect,
  ): Outcome<{ tool: Tool }, AccessDenial> {
    if (!grantedScopes.length) return { ok: false, reason: "empty_scope" };
    const tool = tools.find((candidate) => candidate.name === name);
    const rule = this.#visible(name, new Set(grantedScopes));
    if (tool === undefined || rule === undefined) return { ok: false, reason: "not_visible" };
    return rule.effect === effect ? { ok: true, tool } : { ok: false, reason: "wrong_effect" };
  }
}

/** Reject, rather than truncate, a result over the limit. Also rejects non-JSON data. */
export function boundResult<R extends CallToolResult>(
  result: R,
  maxBytes: number,
): Outcome<{ result: R; bytes: number }, "result_too_large" | "invalid_result"> {
  if (!Number.isSafeInteger(maxBytes) || maxBytes < 1) throw new RangeError("Invalid byte limit");
  try {
    const bytes = utf8Length(canonicalJson(result));
    return bytes <= maxBytes
      ? { ok: true, result, bytes }
      : { ok: false, reason: "result_too_large" };
  } catch {
    return { ok: false, reason: "invalid_result" };
  }
}

export interface BrokerCall {
  readonly tools: readonly Tool[];
  readonly policy: ToolPolicy;
  readonly name: string;
  readonly grantedScopes: readonly string[];
  readonly effect: ToolEffect;
  readonly maxResultBytes: number;
  /** Reached only after authorization, so a denied call starts no process. */
  readonly invoke: (tool: Tool) => Promise<CallToolResult>;
}
export async function brokerCall(
  call: BrokerCall,
): Promise<
  Outcome<
    { result: CallToolResult; bytes: number },
    AccessDenial | "result_too_large" | "invalid_result"
  >
> {
  const access = call.policy.authorize(call.tools, call.name, call.grantedScopes, call.effect);
  if (!access.ok) return access;
  return boundResult(await call.invoke(access.tool), call.maxResultBytes);
}
