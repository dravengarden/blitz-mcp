const LAYERS = [
  {
    num: "Layer 1 · V8 Isolate Boundary",
    title: "3-Isolate workerd Split — Zero Host Capabilities",
    summary:
      "Untrusted LLM code runs inside a dedicated V8 isolate (program) completely isolated from trusted plumbing. Even if user code attempts prototype pollution or forged stdout lines, it cannot reach secrets or hijack completion.",
    bullets: [
      "program isolate receives only the generated api proxy — no fs, no process.env, no raw sockets, no broker secret.",
      "gateway isolate holds the per-run HMAC secret and Unix-socket binding separately from untrusted code.",
      "runner isolate reads bounded output and stamps the terminal frame with a per-run cryptographic nonce.",
      "esbuild strips TypeScript inside the same locked-down sandbox before workerd ever starts.",
    ],
  },
  {
    num: "Layer 2 · Linux Kernel Containment",
    title: "bubblewrap Namespaces + Verified seccomp-BPF Denylist",
    summary:
      "Before any JavaScript runs, the Linux kernel strips capabilities, unshares every namespace, blocks network egress, mounts only the exact ELF library closure read-only, and installs a seccomp-BPF syscall filter.",
    bullets: [
      "bubblewrap launches with --unshare-all, --cap-drop ALL, --die-with-parent, --new-session, and zero network interfaces.",
      "Only the exact dynamic-library closure of workerd/esbuild is mounted read-only; /home, /etc secrets, and host disks do not exist.",
      "seccomp-BPF blocks non-AF_UNIX sockets, ptrace, mount, bpf, io_uring, userfaultfd, and namespace escapes.",
      "Mode::Production runs live startup self-checks (including verifying SeccompFilters in /proc/self/status) and fails closed if any probe fails.",
    ],
  },
  {
    num: "Layer 3 · Lifecycle & Resource Supervision",
    title: "blitz-supervisor over Delegated cgroup v2",
    summary:
      "Blitz never trusts guest JavaScript to honor its own timeout or clean up child tasks. A standalone static supervisor binary owns the cgroup v2 subtree and enforces hard kernel limits.",
    bullets: [
      "Enforces hard memory.max, memory.swap.max = 0, and pids.max per sandbox run.",
      "Independent monotonic wall-clock watchdog terminates busy loops (while(true){}) deterministically.",
      "Cooperative early cancellation aborts in-flight runs immediately when MCP clients send notifications/cancelled.",
      "Unconditionally reaps every process via cgroup.kill before returning a single authoritative verdict.",
    ],
  },
  {
    num: "Layer 4 · Protocol, Authorization & Atomic Writes",
    title: "HMAC Unix Broker, Scoped Grants & Taint-on-Refusal Rollback",
    summary:
      "Every backend call crosses an HMAC-SHA256 Unix-socket broker powered by blitz-core. Inputs are validated at the raw byte level, intersected with the caller's Grant, and writes commit atomically or roll back completely.",
    bullets: [
      "Strict raw-byte ingress rejects duplicate JSON keys, lone UTF-16 surrogates, invalid UTF-8, depth > 64, -0, undeclared numbers, and integers outside ±(2^53 - 1).",
      "Every call is intersected with the run's immutable Grant snapshot and metered against call-count and byte budgets.",
      "Idempotent execute requires OperationId + canonical operation_fingerprint and rejects conflicting replays with operation_conflict.",
      "Staged write programs taint the WriteSession on any refused broker call — even if guest JS catches the error in try/catch — guaranteeing full rollback.",
    ],
  },
];

const SNIPPETS = {
  rust: {
    install: "cargo add blitz-mcp   # or blitz-mcp --no-default-features for custom HTTP transports",
    code: `use std::sync::Arc;
use blitz_mcp::manifest;
use blitz_mcp::sandbox::runtime::{Mode, RunLimits, Runtime, Tools};
use blitz_mcp::server::{BlitzServer, BlitzService, SurfaceConfig};

async fn serve(
    read_handler: Arc<dyn blitz_mcp::sandbox::broker::Handler>,
    grant_provider: Arc<dyn blitz_mcp::server::GrantProvider>,
    action_executor: Arc<dyn blitz_mcp::server::ActionExecutor>,
    write_sessions: Arc<dyn blitz_mcp::server::WriteSessionFactory>,
    receipt_resolver: Arc<dyn blitz_mcp::server::ReceiptResolver>,
) -> Result<(), Box<dyn std::error::Error>> {
    let manifest = Arc::new(manifest::parse(include_bytes!("../manifest.json"))?);
    let runtime = Arc::new(Runtime::start(
        Tools::from_env()?,
        "/run/user/1000/my-blitz".into(),
        Mode::Production,
    )?);

    let service = BlitzService::builder(
        manifest, runtime, read_handler, RunLimits::default(), grant_provider,
    )
    .with_action_executor(action_executor)
    .with_write_sessions(write_sessions)
    .with_receipt_resolver(receipt_resolver)
    .with_surface(SurfaceConfig {
        sdk_resource_uri: Some("myapp://sdk/v1".into()),
        ..SurfaceConfig::default()
    })
    .build();

    let server = BlitzServer::from_service(service);
    server.serve(rmcp::transport::stdio()).await?.waiting().await?;
    Ok(())
}`,
  },
  ts: {
    install: "npm install blitz-mcp",
    code: `import { BlitzClient, ingest, digest } from "blitz-mcp";

const client = new BlitzClient({
  endpoint: "https://api.example.com/mcp/blitz",
  headers: { Authorization: \`Bearer \${process.env.TOKEN}\` },
});

const status = await client.status();
const reply = await client.read(\`
  const failed = await api.orders.list({ status: "failed", limit: 5 });
  return {
    count: failed.items.length,
    total_cents: failed.items.reduce((s, o) => s + o.amount_cents, 0),
  };
\`);

console.log(status.structuredContent, reply.structuredContent);`,
  },
  python: {
    install: "pip install blitz-mcp",
    code: `from blitz_mcp import BlitzClient, ingest, digest

client = BlitzClient(
    endpoint="https://api.example.com/mcp/blitz",
    headers={"Authorization": "Bearer ..."},
)

status = client.status()
reply = client.read("""
  const failed = await api.orders.list({ status: "failed", limit: 5 });
  return { count: failed.items.length };
""")

print(status.structured_content, reply.structured_content)`,
  },
  go: {
    install: "go get github.com/dravengarden/blitz-mcp/sdk/go@v0.1.0",
    code: `package main

import (
    "context"
    "fmt"
    "os"

    "github.com/dravengarden/blitz-mcp/sdk/go/client"
)

func main() {
    c := client.New(
        "https://api.example.com/mcp/blitz",
        client.WithHeader("Authorization", "Bearer "+os.Getenv("TOKEN")),
    )
    reply, err := c.Read(context.Background(), "return await api.orders.list({ limit: 5 });", "ts")
    if err != nil {
        panic(err)
    }
    fmt.Println(reply.StructuredContent)
}`,
  },
  nix: {
    install: "nix build github:dravengarden/blitz-mcp#blitz-runtime",
    code: `# Run the tenant-scoped SQLite commerce demo in 1 command:
nix develop github:dravengarden/blitz-mcp -c cargo run --bin blitz-commerce-demo

# Or pull pinned static Linux release binaries from GitHub Releases:
curl -sLO https://github.com/dravengarden/blitz-mcp/releases/download/v0.1.0/blitz-supervisor-linux-x86_64
curl -sLO https://github.com/dravengarden/blitz-mcp/releases/download/v0.1.0/blitz-gen-linux-x86_64`,
  },
};

function initSecurityLayers() {
  const listEl = document.getElementById("layer-list");
  const detailEl = document.getElementById("layer-detail");
  if (!listEl || !detailEl) return;

  function renderDetail(idx) {
    const l = LAYERS[idx];
    detailEl.innerHTML = `
      <div class="layer-num">${l.num}</div>
      <h3>${l.title}</h3>
      <p>${l.summary}</p>
      <ul class="check-list">
        ${l.bullets.map((b) => `<li><span class="check-icon">[✓]</span><span>${b}</span></li>`).join("")}
      </ul>
    `;
    [...listEl.querySelectorAll(".layer-btn")].forEach((btn, i) => {
      btn.classList.toggle("active", i === idx);
      btn.setAttribute("aria-selected", i === idx ? "true" : "false");
    });
  }

  LAYERS.forEach((l, idx) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.setAttribute("role", "tab");
    btn.className = "layer-btn" + (idx === 0 ? " active" : "");
    btn.innerHTML = `
      <div class="layer-num">${l.num}</div>
      <div class="layer-title">${l.title.split("—")[0].trim()}</div>
      <div class="layer-brief">${l.bullets[0].slice(0, 78)}…</div>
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
  let current = "rust";

  function select(lang) {
    current = lang;
    const item = SNIPPETS[lang];
    if (!item) return;
    installEl.textContent = "$ " + item.install;
    bodyEl.textContent = item.code;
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
  select("rust");
}

function initTheme() {
  const btn = document.getElementById("theme-toggle");
  const saved = localStorage.getItem("blitz-theme");
  if (saved) document.documentElement.dataset.theme = saved;
  function updateLabel() {
    if (!btn) return;
    const light = document.documentElement.dataset.theme === "light";
    btn.textContent = light ? "Dark mode" : "Light mode";
  }
  updateLabel();
  if (btn) {
    btn.addEventListener("click", () => {
      const next = document.documentElement.dataset.theme === "light" ? "dark" : "light";
      document.documentElement.dataset.theme = next;
      localStorage.setItem("blitz-theme", next);
      updateLabel();
    });
  }
}

document.addEventListener("DOMContentLoaded", () => {
  initTheme();
  initSecurityLayers();
  initCodeTabs();
});
