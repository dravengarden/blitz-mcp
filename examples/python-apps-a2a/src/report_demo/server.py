"""Stable MCP report service; the experimental module is imported only on opt-in."""

from __future__ import annotations

from importlib.resources import files

import anyio
from anyio.abc import TaskGroup
from blitz_mcp import VERSION, Server
from blitz_mcp.discovery import AiCatalog, AiCatalogEntry, Remote, ServerCard
from blitz_mcp.protocol import (
    TASKS,
    CachePolicy,
    JsonObject,
    PolicyError,
    RequestContext,
    ResourceUri,
    TaskId,
    Tool,
    ToolCall,
    compact_json,
    string,
)
from blitz_mcp.resources import ResourceContent, ResourceRouter
from blitz_mcp.skills import MemorySkillProvider, SkillCatalog
from blitz_mcp.tasks import MemoryTaskStore, TaskError, TaskManager
from blitz_mcp.ui import App, Csp, summary_result
from starlette.applications import Starlette
from starlette.middleware.trustedhost import TrustedHostMiddleware

from .a2a import A2AReviewer, LocalReviewPeer, Reviewer, ReviewSummary
from .transport import LocalOrigin

NAME = "example.test/python-apps-a2a"
APP_VERSION = "0.1.0"
APP_URI = ResourceUri("ui://reports/quality.html")
SUMMARY_URI = ResourceUri("mem://reports/summary")
SUMMARY = ReviewSummary(records=3, flagged=1)
EMPTY: JsonObject = {"type": "object", "additionalProperties": False}


def report_app() -> App:
    return App.create(
        Tool(
            name="show_report",
            description="Show the synthetic quality report.",
            input_schema=EMPTY,
            annotations={"readOnlyHint": True, "openWorldHint": False},
        ),
        APP_URI,
        files("report_demo").joinpath("report.html").read_text(encoding="utf-8"),
        csp=Csp(connect_domains=[], resource_domains=[], frame_domains=[], base_uri_domains=[]),
        summary_budget=256,
    )


def skills_catalog() -> SkillCatalog:
    root = files("report_demo").joinpath("skills", "report-review")
    return SkillCatalog(
        [
            MemorySkillProvider.from_files(
                "report-review",
                {name: root.joinpath(name).read_bytes() for name in ("SKILL.md", "guide.md")},
            )
        ]
    )


async def finish_review(
    tasks: TaskManager, reviewer: Reviewer, principal: str, task_id: TaskId
) -> None:
    try:
        if (await tasks.get(principal, task_id)).cancel_requested:
            await tasks.transition(principal, task_id, "cancel_ack")
            return
        with anyio.fail_after(8):
            outcome = await reviewer.review(SUMMARY)
        if (await tasks.get(principal, task_id)).cancel_requested:
            # Cancellation of this local task is not authority to cancel a
            # downstream A2A task; that would need its own explicit policy.
            await tasks.transition(principal, task_id, "cancel_ack")
        else:
            await tasks.transition(
                principal, task_id, "complete", result=summary_result(outcome.as_json())
            )
    except Exception:
        try:
            record = await tasks.get(principal, task_id)
            if record.task.status in ("completed", "cancelled", "failed"):
                return
            if record.cancel_requested:
                await tasks.transition(principal, task_id, "cancel_ack")
            else:
                await tasks.transition(
                    principal,
                    task_id,
                    "fail",
                    error=TaskError(code=-32603, message="Synthetic review could not complete"),
                )
        except PolicyError as exc:
            # Retention may expire while a worker is finishing. Never let a
            # missing/terminal task resurrect or cancel sibling review tasks.
            if exc.reason not in ("not_found", "terminal_task"):
                raise


def create_app(origin: str, workers: TaskGroup, *, preview: bool = False) -> Starlette:
    """Compose MCP services and a separate local A2A peer on one loopback host."""
    tasks = TaskManager(MemoryTaskStore(max_tasks=64))
    resources = ResourceRouter()
    resources.add_static(
        ResourceContent(
            uri=SUMMARY_URI,
            text=compact_json(SUMMARY.as_json()).decode("utf-8"),
            mime_type="application/json",
        ),
        name="Quality report counts",
        policy=CachePolicy(ttl_ms=60_000, cache_scope="public"),
    )
    skills = skills_catalog()
    reviewer = A2AReviewer(origin)
    if preview:
        # Stable startup does not import, register, or advertise any draft
        # implementation. Only a deliberately opted-in host gets this route.
        from .preview import create_preview

        server, upload_route = create_preview(resources, skills, tasks)
    else:
        server = Server(NAME, APP_VERSION, resources=resources, skills=skills, tasks=tasks)
        upload_route = None

    report = report_app()

    async def show_report(_ctx: RequestContext, _call: ToolCall) -> JsonObject:
        return report.result(SUMMARY.as_json(), text="Three records; one requires review.")

    async def start_review(ctx: RequestContext, _call: ToolCall) -> JsonObject:
        created = await tasks.create(ctx, ttl_ms=60_000, poll_interval_ms=100)
        workers.start_soon(
            finish_review, tasks, reviewer, ctx.principal, TaskId(string(created["taskId"]))
        )
        return created

    report.register(server, resources)
    server.add_tool(report.tool, show_report)
    server.add_tool(
        Tool(
            name="start_review",
            description="Start an MCP task that delegates aggregate review to the local A2A peer.",
            input_schema=EMPTY,
            annotations={
                "readOnlyHint": False,
                "destructiveHint": False,
                "idempotentHint": False,
                "openWorldHint": False,
            },
        ),
        start_review,
        extension=TASKS,
    )

    card = ServerCard(
        name=NAME,
        version=APP_VERSION,
        description="Report UI, bounded model summaries and local review handoffs.",
        remotes=[
            Remote(
                url="https://python-apps-a2a.example.test/mcp",
                supported_protocol_versions=[VERSION],
            )
        ],
    )
    catalog = AiCatalog(
        entries=[AiCatalogEntry(identifier="urn:air:example.test:mcp:python-apps-a2a", data=card)]
    )
    app = server.http_app(card=card, catalog=catalog, max_request_bytes=64 * 1024)
    peer = LocalReviewPeer(origin + "/a2a")
    app.add_route("/.well-known/agent-card.json", peer.card, methods=["GET"])
    app.add_route("/a2a", peer.rpc, methods=["POST"])
    if upload_route is not None:
        app.router.routes.append(upload_route)
    app.add_middleware(TrustedHostMiddleware, allowed_hosts=["127.0.0.1"])
    app.add_middleware(LocalOrigin, origin=origin)
    return app
