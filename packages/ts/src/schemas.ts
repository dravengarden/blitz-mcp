import { z } from "zod";
import type {
  CallToolResult,
  McpServer,
  RegisteredTool,
  ServerContext,
  ToolAnnotations,
} from "@modelcontextprotocol/server";
import type { Awaitable } from "./types.js";

export function inputSchema<const Shape extends z.ZodRawShape>(shape: Shape): z.ZodObject<Shape> {
  return z.object(shape);
}

export function outputSchema<S extends z.ZodType>(schema: S): S {
  return schema;
}

export interface TypedToolOptions<I extends z.ZodObject, O extends z.ZodType> {
  readonly inputSchema: I;
  readonly outputSchema: O;
  readonly description?: string;
  readonly title?: string;
  readonly annotations?: ToolAnnotations;
  readonly _meta?: Record<string, unknown>;
}

/**
 * Both schemas retain their exact Zod types. The SDK validates argument input;
 * the callback's return value is checked again before it becomes structured output.
 * Output schemas should describe their JSON wire representation, not transform it.
 */
export function registerTypedTool<I extends z.ZodObject, O extends z.ZodType>(
  server: McpServer,
  name: string,
  options: TypedToolOptions<I, O>,
  handler: (args: z.output<I>, context: ServerContext) => Awaitable<NoInfer<z.output<O>>>,
): RegisteredTool {
  // StandardSchema's conditional callback type is evaluated for the concrete
  // object schema at registration; parsing here also validates the generic seam.
  return server.registerTool(
    name,
    {
      ...options,
      inputSchema: options.inputSchema as z.ZodObject,
    },
    async (args, context): Promise<CallToolResult> => {
      const output = await handler(args as z.output<I>, context);
      const structuredContent: unknown = await options.outputSchema.parseAsync(output);
      return { content: [], structuredContent };
    },
  );
}
