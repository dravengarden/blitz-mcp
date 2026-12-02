export const MCP_LATEST = "2026-07-28";
export const MCP_LEGACY = "2025-11-25";

export class BlitzClient {
  constructor({
    endpoint,
    headers = {},
    protocolVersion = MCP_LATEST,
    toolPrefix = "",
    fetchImpl = globalThis.fetch,
  }) {
    if (!endpoint) throw new Error("BlitzClient requires endpoint");
    this.endpoint = endpoint;
    this.headers = { ...headers };
    this.protocolVersion = protocolVersion;
    this.toolPrefix = toolPrefix;
    this.fetchImpl = fetchImpl;
    this.#nextId = 1;
  }

  #nextId;

  async rpc(method, params = {}) {
    const id = this.#nextId++;
    const p = { ...params };
    const headers = {
      "Content-Type": "application/json",
      Accept: "application/json, text/event-stream",
      "MCP-Protocol-Version": this.protocolVersion,
      ...this.headers,
    };
    if (this.protocolVersion === MCP_LATEST) {
      p._meta = {
        ...(p._meta ?? {}),
        "io.modelcontextprotocol/protocolVersion": MCP_LATEST,
        "io.modelcontextprotocol/clientCapabilities": {},
      };
      headers["Mcp-Method"] = method;
      if (method === "tools/call" && typeof p.name === "string") {
        headers["Mcp-Name"] = p.name;
      } else if (method === "resources/read" && typeof p.uri === "string") {
        headers["Mcp-Name"] = p.uri;
      }
    }
    const resp = await this.fetchImpl(this.endpoint, {
      method: "POST",
      headers,
      body: JSON.stringify({ jsonrpc: "2.0", id, method, params: p }),
    });
    const raw = await resp.text();
    if (!resp.ok) {
      throw new Error(`Blitz MCP HTTP ${resp.status}: ${raw}`);
    }
    const ctype = resp.headers.get("content-type") || "";
    const parsed = ctype.includes("text/event-stream")
      ? JSON.parse(
          raw
            .split(/\r?\n/)
            .filter((l) => l.startsWith("data:"))
            .map((l) => l.slice(5).trim())
            .pop() || "{}",
        )
      : JSON.parse(raw);
    if (parsed.error) {
      const err = new Error(parsed.error.message || "JSON-RPC error");
      err.code = parsed.error.code;
      err.data = parsed.error.data;
      throw err;
    }
    return parsed.result;
  }

  async callExactTool(name, args = {}) {
    const result = await this.rpc("tools/call", { name, arguments: args });
    let structured = result?.structuredContent;
    if (structured === undefined) {
      const text = result?.content?.[0]?.text;
      if (typeof text === "string") {
        try {
          structured = JSON.parse(text);
        } catch {
          structured = text;
        }
      } else {
        structured = result;
      }
    }
    return {
      isError: Boolean(result?.isError),
      structuredContent: structured,
      raw: result,
    };
  }

  callTool(name, args = {}) {
    return this.callExactTool(`${this.toolPrefix}${name}`, args);
  }

  listTools() {
    return this.rpc("tools/list");
  }

  listResources() {
    return this.rpc("resources/list");
  }

  readResource(uri) {
    return this.rpc("resources/read", { uri });
  }

  status() {
    return this.callTool("status", {});
  }

  help(topic = "index") {
    return this.callTool("read", { help: topic });
  }

  read(program, { language = "ts", timeoutMs = undefined } = {}) {
    const args = { program, language };
    if (timeoutMs !== undefined) args.timeout_ms = timeoutMs;
    return this.callTool("read", args);
  }

  executeAction({ action, arguments: actionArgs = {}, operation = undefined }) {
    const args = { action, arguments: actionArgs };
    if (operation !== undefined) args.operation = operation;
    return this.callTool("execute", args);
  }

  executeProgram({ program, operation, language = "ts", timeoutMs = undefined }) {
    const args = { program, operation, language };
    if (timeoutMs !== undefined) args.timeout_ms = timeoutMs;
    return this.callTool("execute", args);
  }

  receipt(operation, domain = undefined) {
    const args = { operation };
    if (domain !== undefined) args.domain = domain;
    return this.callTool("receipt", args);
  }
}
