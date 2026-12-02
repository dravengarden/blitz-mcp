export declare const MCP_LATEST: "2026-07-28";
export declare const MCP_LEGACY: "2025-11-25";

export interface BlitzClientOptions {
  endpoint: string;
  headers?: Record<string, string>;
  protocolVersion?: string;
  toolPrefix?: string;
  fetchImpl?: typeof globalThis.fetch;
}

export interface ToolCallReply<T = unknown> {
  isError: boolean;
  structuredContent: T;
  raw: Record<string, unknown>;
}

export declare class BlitzClient {
  endpoint: string;
  headers: Record<string, string>;
  protocolVersion: string;
  toolPrefix: string;
  constructor(opts: BlitzClientOptions);
  rpc(method: string, params?: Record<string, unknown>): Promise<Record<string, unknown>>;
  callExactTool<T = unknown>(name: string, args?: Record<string, unknown>): Promise<ToolCallReply<T>>;
  callTool<T = unknown>(name: string, args?: Record<string, unknown>): Promise<ToolCallReply<T>>;
  listTools(): Promise<Record<string, unknown>>;
  listResources(): Promise<Record<string, unknown>>;
  readResource(uri: string): Promise<Record<string, unknown>>;
  status(): Promise<ToolCallReply>;
  help(topic?: string): Promise<ToolCallReply>;
  read(program: string, opts?: { language?: "ts" | "js"; timeoutMs?: number }): Promise<ToolCallReply>;
  executeAction(opts: {
    action: string;
    arguments?: Record<string, unknown>;
    operation?: string;
  }): Promise<ToolCallReply>;
  executeProgram(opts: {
    program: string;
    operation: string;
    language?: "ts" | "js";
    timeoutMs?: number;
  }): Promise<ToolCallReply>;
  receipt(operation: string, domain?: string): Promise<ToolCallReply>;
}
