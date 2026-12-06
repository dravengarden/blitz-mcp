const MODULES = [
  {
    id: "skills",
    num: "01 · Stable",
    name: "skills",
    short: "SEP-2640 Final",
    spec: "io.modelcontextprotocol/skills · 35 vectors",
    title: "Verified Agent Skills over MCP (SEP-2640)",
    summary:
      "Serve progressive workflow bundles over standard skill:// URIs from directories, embedded filesystems, or dynamic generators, with canonical raw-byte SHA-256 manifests and client-side integrity verification.",
    bullets: [
      "Parses strict JSON-compatible YAML frontmatter in SKILL.md and builds complete file manifests (up to 512 files / 16 MiB per skill).",
      "Exposes standard skills/list, skills/get, resources/read, and optional resources/directory/read (directoryRead capability).",
      "Per-request / per-tenant filtering automatically enforces cacheScope: \"private\" and hides denied nested manifests.",
      "Client lazy loader verifies raw SHA-256 digests against the manifest and invalidates origin-bound approvals on any drift.",
    ],
    imports: {
      TypeScript: "blitz-mcp/skills",
      Rust: "blitz_mcp::skills (blitz-skills)",
      Go: ".../sdk/go/skills",
      Python: "blitz_mcp.skills",
    },
  },
  {
    id: "resources",
    num: "02 · Stable",
    name: "resources",
    short: "Overflow & Cache",
    spec: "2026-07-28 Core + SEP-2549 · 30 vectors",
    title: "Resources, Overflow Middleware & Subscriptions",
    summary:
      "Static resources and RFC 6570 URI templates with scheme/root/byte-size guards, automatic large-output overflow to resource_link, SEP-2549 cache policies, and filtered subscriptions/listen delivery.",
    bullets: [
      "RFC 6570 template routing with exact round-trip re-expansion checks, path traversal rejection, and bounded byte readers.",
      "Overflow middleware spills oversized tools/call payloads to a pluggable TTL store and returns a compact summary + standard resource_link.",
      "Native SEP-2549 caching (ttlMs, cacheScope: \"public\" | \"private\") partitioned strictly by origin and authorization context.",
      "Unified subscriptions/listen correlation issuing _meta[\"io.modelcontextprotocol/subscriptionId\"] and filtering allowed updates.",
    ],
    imports: {
      TypeScript: "blitz-mcp/resources",
      Rust: "blitz_mcp::resources (blitz-resources)",
      Go: ".../sdk/go/resources",
      Python: "blitz_mcp.resources",
    },
  },
  {
    id: "discovery",
    num: "03 · Stable",
    name: "discovery",
    short: "Cards & Registry",
    spec: "server/discover + SEP-2127 · 27 vectors",
    title: "Discovery, Server Cards & Prompt-Cache Stability",
    summary:
      "Stateless capability negotiation, SEP-2127 Server Cards, domain-wide AI Catalogs, official Registry server.json manifests, deterministic tool ordering, and Streamable HTTP routing headers.",
    bullets: [
      "Implements stateless server/discover negotiation without legacy initialize handshakes or session cookies.",
      "Emits and validates <mcp-url>/server-card, /.well-known/ai-catalog.json, and official MCP Registry server.json documents.",
      "Enforces lexicographic tools/list ordering and canonical input/output JSON Schema byte budgets for prompt-cache stability.",
      "Validates and mirrors Mcp-Method, Mcp-Name, and Mcp-Protocol-Version headers at the Streamable HTTP boundary.",
    ],
    imports: {
      TypeScript: "blitz-mcp/discovery",
      Rust: "blitz_mcp::discovery (blitz-discovery)",
      Go: ".../sdk/go/discovery",
      Python: "blitz_mcp.discovery",
    },
  },
  {
    id: "mrtr",
    num: "04 · Stable",
    name: "mrtr",
    short: "SEP-2322 HITL",
    spec: "SEP-2322 Multi Round-Trip · 15 vectors",
    title: "Stateless Multi Round-Trip Requests & Elicitation",
    summary:
      "Drive multi-turn Form Mode and URL Mode user elicitation without server-side session affinity using signed stateless continuation tokens.",
    bullets: [
      "Returns standard resultType: \"input_required\" responses for structured Form Mode schemas and out-of-band URL Mode prompts.",
      "Signs opaque continuation claims (HMAC-SHA256 / AES-GCM AEAD) bound to caller principal, RPC method, tool name, and short TTL.",
      "Validates accepted user form responses against the original schema before resuming tool execution.",
      "Explicit host-driven elicitation callbacks — clients never auto-approve or auto-visit URLs silently.",
    ],
    imports: {
      TypeScript: "blitz-mcp/mrtr",
      Rust: "blitz_mcp::mrtr (blitz-mrtr)",
      Go: ".../sdk/go/mrtr",
      Python: "blitz_mcp.mrtr",
    },
  },
  {
    id: "tasks",
    num: "05 · Stable",
    name: "tasks",
    short: "SEP-2663 Durable",
    spec: "io.modelcontextprotocol/tasks · 20 vectors",
    title: "Server-Directed Durable Tasks",
    summary:
      "Long-running asynchronous tool execution with flat resultType: \"task\" creation, atomic state transitions, cooperative cancellation, and built-in Memory and SQLite stores.",
    bullets: [
      "Persists task records before returning a handle; enforces atomic compare-and-swap transitions so terminal states never resurrect.",
      "Full standard RPC lifecycle: tasks/get, tasks/update (for mid-task input), and cooperative tasks/cancel.",
      "Built-in Memory and restart-persistent SQLite TaskStore adapters across TypeScript, Rust, Go, and Python.",
      "Bounded client polling helpers with abort signals, TTL expiry, and principal ownership checks.",
    ],
    imports: {
      TypeScript: "blitz-mcp/tasks",
      Rust: "blitz_mcp::tasks (blitz-tasks)",
      Go: ".../sdk/go/tasks",
      Python: "blitz_mcp.tasks",
    },
  },
  {
    id: "security",
    num: "06 · Stable",
    name: "security",
    short: "OAuth 2.1 & Pinning",
    spec: "RFC 8707 · 9207 · 9728 · DPoP · 18 vectors",
    title: "OAuth 2.1 Resource Server, Lockfile Pinning & CI Auditors",
    summary:
      "Fail-closed authorization middleware, supply-chain SHA-256 lockfile pinning over tools, Server Cards, and Skills, plus deterministic static auditors for CI.",
    bullets: [
      "OAuth 2.1 Bearer middleware with RFC 9728 protected-resource metadata, exact RFC 8707 audience checks, RFC 9207 issuer checks, and 403 insufficient_scope step-up challenges.",
      "Verifies CIMD (draft-00 in stable; draft-03 via experimental validator), DPoP proof bindings, and RFC 8693 Token Exchange.",
      "Client-side SHA-256 Lockfile Pinning hashes canonical tools/list, server-card, and SEP-2640 skill manifests — failing closed on drift.",
      "Static CI auditors lint provider strict-mode JSON Schemas, tool annotation consistency, hidden characters, and secret-like literals.",
    ],
    imports: {
      TypeScript: "blitz-mcp/security",
      Rust: "blitz_mcp::security (blitz-security)",
      Go: ".../sdk/go/security",
      Python: "blitz_mcp.security",
    },
  },
  {
    id: "observability",
    num: "07 · Stable",
    name: "observability",
    short: "SEP-414 & OTel",
    spec: "SEP-414 W3C Trace · 7 vectors",
    title: "W3C Trace Propagation & Zero-Leakage Telemetry",
    summary:
      "Propagate version-00 W3C Trace Context in MCP _meta while exporting strictly bounded-enum OpenTelemetry GenAI/MCP spans and metrics.",
    bullets: [
      "Extracts and injects traceparent, tracestate, and baggage in request _meta without leaking baggage into telemetry labels.",
      "Exports only fixed, bounded-enum MCP/GenAI semantic dimensions — never arguments, resource URIs, payloads, or raw exception messages.",
      "Composable Tower / Fetch / Go / Python middleware hooks with caller-owned OpenTelemetry exporters.",
      "Separates trace correlation from high-cardinality metrics to prevent PII leakage and cardinality explosions.",
    ],
    imports: {
      TypeScript: "blitz-mcp/observability",
      Rust: "blitz_mcp::observability (blitz-observability)",
      Go: ".../sdk/go/observability",
      Python: "blitz_mcp.observability",
    },
  },
  {
    id: "ui",
    num: "08 · Stable",
    name: "ui",
    short: "MCP Apps Stable",
    spec: "io.modelcontextprotocol/ui · 9 vectors",
    title: "Dual-Track MCP Apps UI & Strict CSP",
    summary:
      "Return interactive HTML UI resources for human reviewers alongside compact, independently byte-bounded structuredContent summaries for models.",
    bullets: [
      "Registers ui:// HTML resources with MIME text/html;profile=mcp-app and explicit HTTPS-only CSP metadata (wildcards rejected).",
      "Binds tool metadata to the UI resource URI while keeping full HTML strictly off the model-facing result track.",
      "Enforces independent byte budgets on model-facing structuredContent summaries to protect context windows.",
      "Host-sandboxed by design: Blitz validates bindings and CSP policies without rendering untrusted HTML in-process.",
    ],
    imports: {
      TypeScript: "blitz-mcp/ui",
      Rust: "blitz_mcp::ui (blitz-ui)",
      Go: ".../sdk/go/ui",
      Python: "blitz_mcp.ui",
    },
  },
  {
    id: "client",
    num: "09 · Stable",
    name: "client",
    short: "Composed Client",
    spec: "Stateless 2026-07-28 Client",
    title: "Composable Stateless MCP Client",
    summary:
      "Unifies official SDK client transports with stateless discovery, scoped caching, verified Skills loading, lazy resource links, subscriptions, MRTR, Tasks, tracing, and lockfile pinning.",
    bullets: [
      "Always discovers peers via the modern 2026-07-28 envelope and rejects legacy session fallback.",
      "Response cache respects ttlMs, cacheScope, origin, and full authorization-context partitioning with subscription invalidation.",
      "Lazily resolves overflow resource_link references over the same MCP connection only when requested.",
      "Exposes the underlying official SDK client directly whenever raw SDK methods are needed.",
    ],
    imports: {
      TypeScript: "blitz-mcp/client",
      Rust: "blitz_mcp::client (blitz-client)",
      Go: ".../sdk/go/client",
      Python: "blitz_mcp.Client",
    },
  },
  {
    id: "experimental",
    num: "+1 · Opt-In Preview",
    name: "experimental/2027-03-30",
    short: "Isolated Draft Boundary",
    spec: "Draft 2027-03-30 · 59 vectors",
    experimental: true,
    title: "Explicit Opt-In Frontier 2027-03-30 Projections",
    summary:
      "Strictly isolated draft models and negotiation gates for upcoming 2027-03-30 MCP changes. Default entrypoints never import, register, or advertise these capabilities.",
    bullets: [
      "Draft extensions: io.modelcontextprotocol/files (metadata-first + upload_required), interceptors (SEP-2624), events (SEP-3415), variants (SEP-2053), and filesystems.",
      "Includes CIMD draft-03 document/fetch validation and restored optional _meta on CreateMessage, Elicit, and ListRoots payloads.",
      "Requires explicit preview=true opt-in and mutual peer extension intersection before exposing any draft capability.",
      "Verified by 59 dedicated conformance vectors including strict isolation assertions confirming zero leakage into stable entrypoints.",
    ],
    imports: {
      TypeScript: "blitz-mcp/experimental/2027-03-30",
      Rust: "blitz_mcp::experimental (feature)",
      Go: ".../sdk/go/experimental/v20270330",
      Python: "blitz_mcp.experimental.v2027_03_30",
    },
  },
];

const SNIPPETS = {
  ts: {
    install: "npm install blitz-mcp   # official @modelcontextprotocol/server & client 2.4.0",
    code: `import { z } from "zod";
import {
  createServer,
  createHttpHandler,
  inputSchema,
  outputSchema,
  registerTypedTool,
} from "blitz-mcp";
import { installOrderedToolCatalog } from "blitz-mcp/discovery";
import { attachSkills, loadDirectorySkills, SKILLS_EXTENSION, VerifiedSkills } from "blitz-mcp/skills";
import { connectHttp } from "blitz-mcp/client";

const skillProvider = await loadDirectorySkills("./skills");

// Stateless per-request factory on the official TypeScript MCP SDK
const handler = createHttpHandler(() => {
  const server = createServer({ name: "example.test/notes", version: "2.0.0" });
  const echo = registerTypedTool(
    server,
    "echo",
    {
      inputSchema: inputSchema({ message: z.string() }),
      outputSchema: outputSchema(z.object({ message: z.string() })),
    },
    ({ message }) => ({ message }),
  );
  installOrderedToolCatalog(server, [{ name: "echo", registration: echo }], 4096);
  attachSkills(server, { providers: [skillProvider], directoryRead: true });
  return server;
});

// Composed client with verified SEP-2640 Skills
const client = await connectHttp(
  new URL("https://example.test/mcp"),
  { name: "example.test/client", version: "2.0.0" },
  { capabilities: { extensions: { [SKILLS_EXTENSION]: {} } } },
);
const verified = new VerifiedSkills(client);
const entries = await verified.list();
const skillDoc = await verified.read(entries[0]!);`,
  },
  rust: {
    install: "cargo add blitz-mcp --features skills,resources,discovery,tasks,security",
    code: `use std::{collections::BTreeMap, sync::Arc};
use blitz_mcp::{
    discovery::ToolCatalog,
    protocol::{Stable, ToolCall},
    resources::{MemoryOverflowStore, OverflowLayer, OverflowPolicy},
    skills::{Catalog, EmbeddedProvider},
    tasks::{SqliteTaskStore, TaskRegistry},
};
use tower::ServiceBuilder;

// Compose only the modules you need over your own rmcp::ServerHandler
let mut skills = Catalog::new(60_000, false, true);
skills.add(EmbeddedProvider::new(
    "ops-review",
    BTreeMap::from([("SKILL.md".into(), include_bytes!("../SKILL.md").to_vec())]),
)?)?;

let overflow = Arc::new(MemoryOverflowStore::default());
let tasks = TaskRegistry::new(Arc::new(SqliteTaskStore::open("tasks.sqlite")?));

// Layer automatic large-output overflow onto any Tower tool service
let tool_pipeline = ServiceBuilder::new()
    .layer(OverflowLayer::new(overflow, OverflowPolicy::default()))
    .service(my_tool_service);

// Wrap your rmcp::ServerHandler with Stable to enforce stateless 2026-07-28
let handler = Stable::new(MyOpsHandler::new(skills, ToolCatalog::default(), tasks));`,
  },
  go: {
    install: "go get github.com/dravengarden/blitz-mcp/sdk/go",
    code: `package main

import (
    "context"
    "embed"
    "io/fs"

    "github.com/dravengarden/blitz-mcp/sdk/go/discovery"
    "github.com/dravengarden/blitz-mcp/sdk/go/protocol"
    "github.com/dravengarden/blitz-mcp/sdk/go/skills"
    "github.com/modelcontextprotocol/go-sdk/mcp"
)

//go:embed skills
var skillAssets embed.FS

func newServer() (*mcp.Server, error) {
    caps := &mcp.ServerCapabilities{
        Resources: &mcp.ResourceCapabilities{Subscribe: true},
    }
    caps.AddExtension(skills.Extension, map[string]any{"directoryRead": true})

    // Official go-sdk v1.9.0 server with stateless 2026-07-28 enforcement
    s := protocol.NewServerWithOptions("example.test/gateway", "2.0.0", mcp.ServerOptions{
        Capabilities: caps,
    })
    s.AddReceivingMiddleware(discovery.BudgetMiddleware(8192))

    tree, err := fs.Sub(skillAssets, "skills")
    if err != nil {
        return nil, err
    }
    catalog := skills.Catalog{{Provider: skills.FSProvider{FS: tree, Base: "skill://gateway"}}}
    if err := skills.RegisterWithTTL(s, catalog, 60_000); err != nil {
        return nil, err
    }
    return s, skills.RegisterDirectory(s, catalog, 60_000)
}`,
  },
  python: {
    install: "pip install blitz-mcp   # official mcp 2.3.0 + pydantic v2 + anyio",
    code: `import anyio
from blitz_mcp import Client, Server
from blitz_mcp.protocol import JsonObject, RequestContext, Tool, ToolCall, tool_result
from blitz_mcp.resources import MemoryOverflowStore, OverflowMiddleware, Subscriptions
from blitz_mcp.skills import MemorySkillProvider, SkillCatalog
from blitz_mcp.tasks import MemoryTaskStore, TaskManager

source = MemorySkillProvider.from_files(
    "sample",
    {"SKILL.md": b"---\\nname: sample\\ndescription: Sample notes\\n---\\n# Sample\\n"},
)

server = Server(
    "example.test/sample",
    skills=SkillCatalog([source]),
    overflow=OverflowMiddleware(MemoryOverflowStore(), threshold_bytes=1024),
    subscriptions=Subscriptions(),
    tasks=TaskManager(MemoryTaskStore()),
)

async def echo(ctx: RequestContext, call: ToolCall) -> JsonObject:
    return tool_result(structured_content={"echo": call.arguments["text"]})

server.add_tool(
    Tool(name="echo", input_schema={"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}),
    echo,
)

async def main() -> None:
    async with Client(server, skills=True, tasks=True) as client:
        reply = await client.call_tool("echo", {"text": "Hello MCP 2026-07-28"})
        listed = await client.skills.list()
        verified = await client.skills.read_verified(listed[0], listed[0].uri)
        print(reply["structuredContent"], len(verified.text))

anyio.run(main)`,
  },
};

const INTEROP_LANGS = ["TypeScript", "Rust", "Go", "Python"];
const INTEROP_CHECKS = [
  "server/discover",
  "tools/list (ordered)",
  "tools/call echo",
  "skills/list + SHA-256 verify",
  "resources/read",
  "overflow -> resource_link",
  "MRTR Form Mode",
  "tasks/get + cancel",
  "MCP Apps ui://",
];

const KEYWORDS = {
  rust: new Set([
    "as", "async", "await", "break", "const", "continue", "crate", "dyn",
    "else", "enum", "false", "fn", "for", "if", "impl", "in", "let", "loop",
    "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self",
    "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
    "where", "while",
  ]),
  ts: new Set([
    "as", "async", "await", "break", "case", "catch", "class", "const",
    "continue", "default", "else", "export", "extends", "false", "finally",
    "for", "from", "function", "if", "import", "in", "instanceof", "interface",
    "let", "new", "null", "of", "return", "static", "switch", "this", "throw",
    "true", "try", "type", "typeof", "undefined", "var", "void", "while",
  ]),
  python: new Set([
    "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "False", "finally", "for",
    "from", "global", "if", "import", "in", "is", "lambda", "None", "not",
    "or", "pass", "raise", "return", "True", "try", "while", "with", "yield",
  ]),
  go: new Set([
    "break", "case", "chan", "const", "continue", "default", "defer", "else",
    "fallthrough", "false", "for", "func", "go", "goto", "if", "import",
    "interface", "map", "nil", "package", "range", "return", "select",
    "struct", "switch", "true", "type", "var",
  ]),
  nix: new Set(["develop", "run", "build", "add", "install", "get"]),
};

const BUILTINS = {
  rust: new Set(["Arc", "Box", "Result", "Option", "Some", "None", "Ok", "Err", "String", "Vec", "BTreeMap"]),
  ts: new Set(["console", "process", "Promise", "Error", "JSON", "Object", "Array", "URL"]),
  python: new Set(["print", "len", "dict", "list", "str", "int", "float", "bool", "Exception"]),
  go: new Set(["panic", "error", "string", "int", "bool", "any", "context", "embed", "fs", "mcp"]),
  nix: new Set(["nix", "cargo", "npm", "pip", "go"]),
};

function escHtml(str) {
  return str
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function tokSpan(cls, raw) {
  return `<span class="${cls}">${escHtml(raw)}</span>`;
}

function scanTemplateLiteral(code, start) {
  let out = tokSpan("tok-str", "`");
  let pos = start + 1;
  let chunkStart = pos;

  while (pos < code.length) {
    const ch = code[pos];
    if (ch === "\\") {
      pos += 2;
      continue;
    }
    if (ch === "`") {
      out += tokSpan("tok-str", code.slice(chunkStart, pos + 1));
      return { html: out, nextPos: pos + 1 };
    }
    if (ch === "$" && code[pos + 1] === "{") {
      if (pos > chunkStart) {
        out += tokSpan("tok-str", code.slice(chunkStart, pos));
      }
      out += tokSpan("tok-macro", "${");
      let depth = 1;
      let exprPos = pos + 2;
      while (exprPos < code.length && depth > 0) {
        if (code[exprPos] === "{") depth++;
        else if (code[exprPos] === "}") depth--;
        exprPos++;
      }
      const exprBody = code.slice(pos + 2, exprPos - (depth === 0 ? 1 : 0));
      out += highlightCode("ts", exprBody);
      if (depth === 0) out += tokSpan("tok-macro", "}");
      pos = exprPos;
      chunkStart = pos;
      continue;
    }
    pos++;
  }
  out += tokSpan("tok-str", code.slice(chunkStart));
  return { html: out, nextPos: code.length };
}

function highlightCode(lang, code) {
  const kws = KEYWORDS[lang] || KEYWORDS.ts;
  const builtins = BUILTINS[lang] || new Set();
  const out = [];
  let pos = 0;

  while (pos < code.length) {
    const slice = code.slice(pos);

    const ws = slice.match(/^\s+/);
    if (ws) {
      out.push(ws[0]);
      pos += ws[0].length;
      continue;
    }

    if (lang === "python" || lang === "nix") {
      const com = slice.match(/^#[^\n]*/);
      if (com) {
        out.push(tokSpan("tok-com", com[0]));
        pos += com[0].length;
        continue;
      }
    } else {
      const com = slice.match(/^(?:\/\/[^\n]*|\/\*[\s\S]*?\*\/)/);
      if (com) {
        out.push(tokSpan("tok-com", com[0]));
        pos += com[0].length;
        continue;
      }
    }

    if (lang === "python") {
      const tri = slice.match(/^[bfrBFR]?(?:"""[\s\S]*?"""|'''[\s\S]*?''')/);
      if (tri) {
        out.push(tokSpan("tok-str", tri[0]));
        pos += tri[0].length;
        continue;
      }
      const bstr = slice.match(/^[bfrBFR](?:"(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*')/);
      if (bstr) {
        out.push(tokSpan("tok-str", bstr[0]));
        pos += bstr[0].length;
        continue;
      }
    }

    if (lang === "ts" && code[pos] === "`") {
      const tpl = scanTemplateLiteral(code, pos);
      out.push(tpl.html);
      pos = tpl.nextPos;
      continue;
    }

    if (lang === "go" && code[pos] === "`") {
      const raw = slice.match(/^`[^`]*`/);
      if (raw) {
        out.push(tokSpan("tok-str", raw[0]));
        pos += raw[0].length;
        continue;
      }
    }

    if (lang === "rust") {
      const rawStr = slice.match(/^r(#*)"[\s\S]*?"\1/);
      if (rawStr) {
        out.push(tokSpan("tok-str", rawStr[0]));
        pos += rawStr[0].length;
        continue;
      }
      const attr = slice.match(/^#!?\[[^\]]*\]/);
      if (attr) {
        out.push(tokSpan("tok-macro", attr[0]));
        pos += attr[0].length;
        continue;
      }
      const life = slice.match(/^'[A-Za-z_][A-Za-z0-9_]*\b(?!')/);
      if (life) {
        out.push(tokSpan("tok-type", life[0]));
        pos += life[0].length;
        continue;
      }
    }

    const qstr = slice.match(/^(?:"(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*')/);
    if (qstr) {
      out.push(tokSpan("tok-str", qstr[0]));
      pos += qstr[0].length;
      continue;
    }

    if (lang === "nix") {
      const uri = slice.match(/^(?:https?:\/\/|github:)[^\s#]+/);
      if (uri) {
        out.push(tokSpan("tok-str", uri[0]));
        pos += uri[0].length;
        continue;
      }
      const flag = slice.match(/^--?[A-Za-z0-9_-]+/);
      if (flag) {
        out.push(tokSpan("tok-macro", flag[0]));
        pos += flag[0].length;
        continue;
      }
      const pkg = slice.match(/^[A-Za-z_][A-Za-z0-9_./-]*(?:-[A-Za-z0-9_./-]+)+/);
      if (pkg) {
        out.push(tokSpan("tok-prop", pkg[0]));
        pos += pkg[0].length;
        continue;
      }
    }

    if (lang === "rust") {
      const mac = slice.match(/^[A-Za-z_][A-Za-z0-9_]*!/);
      if (mac) {
        out.push(tokSpan("tok-macro", mac[0]));
        pos += mac[0].length;
        continue;
      }
    }

    const num = slice.match(/^(?:0x[0-9a-fA-F_]+|0b[01_]+|\d[\d_]*(?:\.[\d_]+)?)\b/);
    if (num) {
      out.push(tokSpan("tok-num", num[0]));
      pos += num[0].length;
      continue;
    }

    const ident = slice.match(/^[A-Za-z_][A-Za-z0-9_]*/);
    if (ident) {
      const word = ident[0];
      const after = code.slice(pos + word.length);
      if (kws.has(word)) {
        out.push(tokSpan("tok-kw", word));
      } else if (builtins.has(word)) {
        out.push(tokSpan(lang === "nix" ? "tok-fn" : "tok-type", word));
      } else if (/^\s*:(?!:)/.test(after)) {
        out.push(tokSpan("tok-prop", word));
      } else if (lang === "rust" && /^::/.test(after) && /^[a-z_]/.test(word)) {
        out.push(tokSpan("tok-ns", word));
      } else if (/^[A-Z]/.test(word)) {
        out.push(tokSpan("tok-type", word));
      } else if (/^\s*\(/.test(after)) {
        out.push(tokSpan("tok-fn", word));
      } else {
        out.push(escHtml(word));
      }
      pos += word.length;
      continue;
    }

    const op = slice.match(/^(?:::|->|=>|:=|\.\.|[=+\-*/<>!&|?]+)/);
    if (op) {
      out.push(tokSpan("tok-op", op[0]));
      pos += op[0].length;
      continue;
    }

    out.push(escHtml(code[pos]));
    pos++;
  }

  return out.join("");
}

function highlightInstall(cmd) {
  return `<span class="tok-prompt">$ </span>${highlightCode("nix", cmd)}`;
}

function initModuleExplorer() {
  const listEl = document.getElementById("module-list");
  const detailEl = document.getElementById("module-detail");
  if (!listEl || !detailEl) return;

  function renderDetail(idx) {
    const m = MODULES[idx];
    const badgeCls = m.experimental ? "tag tag-exp" : "tag tag-ice";
    const checkCls = m.experimental ? "check-icon check-exp" : "check-icon";
    const checkMark = m.experimental ? "[+]" : "[✓]";
    const importsHtml = Object.entries(m.imports)
      .map(
        ([lang, path]) =>
          `<div class="entrypoint-item"><span>${escHtml(lang)}</span><code>${escHtml(path)}</code></div>`,
      )
      .join("");

    detailEl.innerHTML = `
      <div class="mod-detail-head">
        <span class="mod-num">${escHtml(m.num)}</span>
        <span class="${badgeCls}">${escHtml(m.spec)}</span>
      </div>
      <h3>${escHtml(m.title)}</h3>
      <p>${escHtml(m.summary)}</p>
      <ul class="check-list">
        ${m.bullets
          .map((b) => `<li><span class="${checkCls}">${checkMark}</span><span>${escHtml(b)}</span></li>`)
          .join("")}
      </ul>
      <div class="mod-imports">
        <div class="mod-imports-title">4-Language Module Mapping</div>
        <div class="mod-import-grid">${importsHtml}</div>
      </div>
    `;

    [...listEl.querySelectorAll(".mod-btn")].forEach((btn, i) => {
      const on = i === idx;
      btn.classList.toggle("active", on);
      btn.setAttribute("aria-selected", on ? "true" : "false");
    });
  }

  MODULES.forEach((m, idx) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.setAttribute("role", "tab");
    btn.className =
      "mod-btn" +
      (m.id === "client" ? " mod-wide" : "") +
      (m.experimental ? " mod-exp" : "") +
      (idx === 0 ? " active" : "");
    btn.innerHTML = `
      <div class="mod-num">${escHtml(m.num)}</div>
      <div class="mod-name">${escHtml(m.name)}</div>
      <div class="mod-tag">${escHtml(m.short)}</div>
    `;
    btn.addEventListener("click", () => renderDetail(idx));
    listEl.appendChild(btn);
  });

  renderDetail(0);
}

function initCodeTabs() {
  const tabs = document.querySelectorAll("[data-lang]");
  const installEl = document.getElementById("code-install");
  const bodyEl = document.getElementById("code-body");
  const copyBtn = document.getElementById("copy-code-btn");
  if (!installEl || !bodyEl) return;

  let current = "ts";

  function select(lang) {
    current = lang;
    const item = SNIPPETS[lang];
    if (!item) return;
    installEl.innerHTML = highlightInstall(item.install);
    bodyEl.innerHTML = highlightCode(lang, item.code);
    tabs.forEach((t) => {
      const on = t.dataset.lang === lang;
      t.classList.toggle("active", on);
      t.setAttribute("aria-selected", on ? "true" : "false");
    });
  }

  tabs.forEach((btn) => btn.addEventListener("click", () => select(btn.dataset.lang)));
  if (copyBtn) {
    copyBtn.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(SNIPPETS[current].code);
        copyBtn.textContent = "Copied!";
        setTimeout(() => { copyBtn.textContent = "Copy"; }, 1400);
      } catch {
        copyBtn.textContent = "Copy failed";
      }
    });
  }
  select("ts");
}

function initInteropMatrix() {
  const tbody = document.getElementById("interop-matrix-body");
  const detailEl = document.getElementById("interop-detail");
  if (!tbody || !detailEl) return;

  const buttons = [];

  function selectPair(clientLang, serverLang, activeBtn) {
    buttons.forEach((b) => {
      const on = b === activeBtn;
      b.classList.toggle("active", on);
      b.setAttribute("aria-pressed", on ? "true" : "false");
    });

    detailEl.innerHTML = `
      <div>
        <strong>${escHtml(clientLang)} Client → ${escHtml(serverLang)} Server</strong>
        <span> · Verified stateless MCP 2026-07-28 over loopback HTTP &amp; STDIO</span>
      </div>
      <div class="interop-chips">
        ${INTEROP_CHECKS.map((c) => `<span class="interop-chip">${escHtml(c)}</span>`).join("")}
      </div>
    `;
  }

  INTEROP_LANGS.forEach((clientLang, rIdx) => {
    const tr = document.createElement("tr");
    const rowHead = document.createElement("td");
    rowHead.textContent = `${clientLang} Client`;
    tr.appendChild(rowHead);

    INTEROP_LANGS.forEach((serverLang, cIdx) => {
      const td = document.createElement("td");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "matrix-cell-btn";
      btn.textContent = "✓ HTTP · STDIO";
      btn.setAttribute("aria-label", `${clientLang} client to ${serverLang} server verified`);
      btn.addEventListener("click", () => selectPair(clientLang, serverLang, btn));
      buttons.push(btn);
      td.appendChild(btn);
      tr.appendChild(td);
      if (rIdx === 0 && cIdx === 1) {
        btn.dataset.initial = "true";
      }
    });

    tbody.appendChild(tr);
  });

  const initialBtn = buttons.find((b) => b.dataset.initial === "true") || buttons[0];
  if (initialBtn) {
    selectPair("TypeScript", "Rust", initialBtn);
  }
}

function initTheme() {
  const btn = document.getElementById("theme-toggle");
  const meta = document.getElementById("meta-theme-color");
  const mq = window.matchMedia ? window.matchMedia("(prefers-color-scheme: light)") : null;

  function getMode() {
    const saved = localStorage.getItem("blitz-theme");
    return saved === "dark" || saved === "light" ? saved : "system";
  }

  function resolve(mode) {
    if (mode === "light" || mode === "dark") return mode;
    return mq && mq.matches ? "light" : "dark";
  }

  function apply(mode) {
    const resolved = resolve(mode);
    document.documentElement.dataset.theme = resolved;
    document.documentElement.dataset.themeMode = mode;
    if (meta) {
      meta.setAttribute("content", resolved === "light" ? "#ffffff" : "#080e1c");
    }
    if (btn) {
      const label = mode === "system" ? "System" : mode === "light" ? "Light" : "Dark";
      const hint = mode === "system"
        ? `Theme: System (${resolved === "light" ? "Light" : "Dark"})`
        : `Theme: ${label}`;
      btn.textContent = label;
      btn.setAttribute("title", hint);
      btn.setAttribute("aria-label", `${hint} — click to switch`);
    }
  }

  apply(getMode());

  if (mq) {
    mq.addEventListener("change", () => {
      if (getMode() === "system") apply("system");
    });
  }

  if (btn) {
    btn.addEventListener("click", () => {
      const curMode = getMode();
      let nextMode;
      if (curMode === "system") {
        nextMode = resolve("system") === "light" ? "dark" : "light";
      } else {
        const startOpposite = mq && mq.matches ? "dark" : "light";
        nextMode = curMode === startOpposite ? (curMode === "light" ? "dark" : "light") : "system";
      }
      if (nextMode === "system") {
        localStorage.removeItem("blitz-theme");
      } else {
        localStorage.setItem("blitz-theme", nextMode);
      }
      apply(nextMode);
    });
  }
}

document.addEventListener("DOMContentLoaded", () => {
  initTheme();
  initModuleExplorer();
  initCodeTabs();
  initInteropMatrix();
});
