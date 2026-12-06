import { z } from "zod";
import type { ToolCatalogEntry } from "../../discovery.js";
import type { Outcome } from "../../types.js";

export interface ServerVariant {
  id: string;
  description: string;
  hints?: Record<string, string> | undefined;
  status?: "stable" | "experimental" | "deprecated" | undefined;
}
export interface VariantHints {
  description?: string;
  hints?: Record<string, string[]>;
}
export const variantSchema: z.ZodType<ServerVariant> = z.object({
  id: z.string().min(1),
  description: z.string(),
  hints: z.record(z.string(), z.string()).optional(),
  status: z.enum(["stable", "experimental", "deprecated"]).optional(),
});
export function selectVariant<T extends ToolCatalogEntry>(
  availableVariants: readonly string[],
  catalogs: Readonly<Record<string, readonly T[]>>,
  selected?: string,
): Outcome<{ variant: string; tools: readonly T[] }, "invalid_variants" | "unknown_variant"> {
  const first = availableVariants[0];
  if (
    first === undefined ||
    availableVariants.some((id) => !id) ||
    new Set(availableVariants).size !== availableVariants.length ||
    availableVariants.some((id) => !Object.hasOwn(catalogs, id))
  )
    return { ok: false, reason: "invalid_variants" };
  const variant = selected ?? first;
  if (!availableVariants.includes(variant)) return { ok: false, reason: "unknown_variant" };
  const tools = catalogs[variant];
  if (tools === undefined) return { ok: false, reason: "invalid_variants" };
  return { ok: true, variant, tools };
}
