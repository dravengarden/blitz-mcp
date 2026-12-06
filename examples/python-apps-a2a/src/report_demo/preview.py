"""Explicit 2027-03-30 projection: bounded metadata-first uploads and interceptors."""

from __future__ import annotations

import base64
import hashlib
import re
from dataclasses import dataclass
from time import monotonic
from typing import Literal
from uuid import uuid4

import anyio
from blitz_mcp.experimental.v2027_03_30 import (
    FILES,
    INTERCEPTORS,
    FileInput,
    Hook,
    Interceptor,
    InterceptorBinding,
    InterceptorChain,
    MutationDecision,
    PreviewServer,
    UploadTarget,
    ValidationDecision,
    plan_uploads,
    upload_required,
)
from blitz_mcp.mrtr import ContinuationCodec
from blitz_mcp.protocol import (
    ContinuationToken,
    JsonObject,
    JsonValue,
    PolicyError,
    RequestContext,
    Tool,
    ToolCall,
    canonical_bytes,
    object_value,
    objects,
    string,
)
from blitz_mcp.resources import ResourceRouter
from blitz_mcp.skills import SkillCatalog
from blitz_mcp.tasks import TaskManager
from blitz_mcp.ui import summary_result
from starlette.requests import Request
from starlette.responses import Response
from starlette.routing import Route

from .transport import read_bounded

MAX_FILE_BYTES = 4096
TICKET_TTL = 60
TOOL_NAME = "import_note"
type Phase = Literal["request", "response"]


@dataclass(slots=True)
class PendingUpload:
    token: ContinuationToken
    principal: str
    args: bytes
    expires: float
    file: FileInput
    data: bytes | None = None


class Uploads:
    """Bounded per-process tickets. Neither bytes nor state survive restart."""

    def __init__(self) -> None:
        self._pending: dict[str, PendingUpload] = {}
        self._codec = ContinuationCodec(max_ttl_ms=TICKET_TTL * 1000)

    def _expire(self) -> None:
        now = monotonic()
        self._pending = {
            key: ticket for key, ticket in self._pending.items() if ticket.expires > now
        }

    async def import_note(self, ctx: RequestContext, call: ToolCall) -> JsonObject:
        ctx.require(FILES)
        ctx.require(INTERCEPTORS)
        if call.input_responses is not None:
            raise PolicyError("unexpected_input_responses")
        self._expire()
        files = [FileInput.model_validate(item) for item in objects(call.arguments.get("files"))]
        missing = plan_uploads(files, max_size=MAX_FILE_BYTES, upload_supported=True)
        if (
            len(files) != 1
            or len(missing) != 1
            or files[0].mime_type != "text/plain"
            or files[0].digest is None
            or files[0].data is not None
            or files[0].size == 0
        ):
            raise PolicyError("expected_metadata_only_text")
        normalized_args = canonical_bytes(call.arguments)
        if call.request_state is None:
            if len(self._pending) >= 32:
                raise PolicyError("upload_capacity")
            ticket_id = uuid4().hex
            # The codec authenticates the caller/method and a tool-scoped
            # random ticket ID. The store also binds normalized arguments.
            token = self._codec.issue(
                principal=ctx.principal,
                method=ctx.method,
                name=f"{call.name}:{ticket_id}",
                ttl_ms=TICKET_TTL * 1000,
            )
            self._pending[ticket_id] = PendingUpload(
                token, ctx.principal, normalized_args, monotonic() + TICKET_TTL, files[0]
            )
            return upload_required(
                [
                    UploadTarget(
                        file_id=missing[0],
                        path=f"/uploads/{ticket_id}",
                        credentials="omit",
                        method="PUT",
                    )
                ],
                token,
            )

        for ticket_id, ticket in self._pending.items():
            if ticket.token != call.request_state or ticket.principal != ctx.principal:
                continue
            self._codec.verify(
                call.request_state,
                principal=ctx.principal,
                method=ctx.method,
                name=f"{call.name}:{ticket_id}",
            )
            if ticket.args != normalized_args or ticket.data is None:
                raise PolicyError("upload_incomplete_or_changed")
            note = ticket.data.decode("utf-8")
            summary: JsonObject = {
                "label": string(call.arguments["label"]),
                "bytes": len(ticket.data),
                "lines": len(note.splitlines()),
            }
            del self._pending[ticket_id]
            # Never put the uploaded text into the model result or logs.
            return summary_result(summary)
        raise PolicyError("unknown_upload")

    async def put(self, request: Request) -> Response:
        self._expire()
        ticket_id: object = request.path_params.get("ticket")
        if not isinstance(ticket_id, str) or ticket_id not in self._pending:
            return Response(status_code=404)
        ticket = self._pending[ticket_id]
        if ticket.data is not None:
            return Response(status_code=409)
        try:
            with anyio.fail_after(5):
                body = await read_bounded(request, MAX_FILE_BYTES)
            body.decode("utf-8")
        except TimeoutError:
            return Response(status_code=408)
        except ValueError:
            return Response(status_code=400)
        # The read awaited I/O; recheck that the same ticket is live and
        # hasn't been filled/consumed while this request was receiving bytes.
        self._expire()
        if self._pending.get(ticket_id) is not ticket or ticket.data is not None:
            return Response(status_code=409)
        digest = base64.urlsafe_b64encode(hashlib.sha256(body).digest()).rstrip(b"=").decode()
        if (
            ticket.file.digest is None
            or len(body) != ticket.file.size
            or digest != ticket.file.digest.value
        ):
            return Response(status_code=400)
        ticket.data = body
        return Response(status_code=204)


def interceptors() -> InterceptorChain:
    hook = Hook(events=["tools/call"], phase="request")

    async def validate(
        _ctx: RequestContext, phase: Phase, payload: JsonValue
    ) -> ValidationDecision:
        args = object_value(payload)
        label = args.get("label")
        valid = "label" not in args or (
            isinstance(label, str)
            and len(label) <= 32
            and re.fullmatch(r"[A-Za-z0-9 -]+", label) is not None
            and bool(label.strip())
        )
        return ValidationDecision(
            interceptor="validate-label", phase=phase, valid=valid, severity="error"
        )

    async def normalize(_ctx: RequestContext, phase: Phase, payload: JsonValue) -> MutationDecision:
        args = object_value(payload)
        if "label" in args:
            args["label"] = string(args["label"]).strip().lower()
        return MutationDecision(
            interceptor="normalize-label", phase=phase, modified="label" in args, payload=args
        )

    # The SDK runs validators before mutators, irrespective of this order.
    return InterceptorChain(
        [
            InterceptorBinding(
                Interceptor(name="normalize-label", type="mutation", hooks=[hook], fail_open=False),
                normalize,
            ),
            InterceptorBinding(
                Interceptor(
                    name="validate-label", type="validation", hooks=[hook], fail_open=False
                ),
                validate,
            ),
        ]
    )


def create_preview(
    resources: ResourceRouter, skills: SkillCatalog, tasks: TaskManager
) -> tuple[PreviewServer, Route]:
    uploads = Uploads()
    server = PreviewServer(
        "example.test/python-apps-a2a",
        version="0.1.0",
        preview=True,
        resources=resources,
        skills=skills,
        tasks=tasks,
        files=True,
        interceptors=interceptors(),
    )
    server.add_tool(
        Tool(
            name=TOOL_NAME,
            description="Import one small synthetic UTF-8 note by metadata-first upload.",
            annotations={
                "readOnlyHint": False,
                "destructiveHint": False,
                "idempotentHint": False,
                "openWorldHint": False,
            },
            input_schema={
                "type": "object",
                "properties": {
                    "label": {"type": "string", "minLength": 1, "maxLength": 32},
                    "files": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string", "minLength": 1, "maxLength": 128},
                                "mimeType": {"const": "text/plain"},
                                "size": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "maximum": MAX_FILE_BYTES,
                                },
                                "digest": {
                                    "type": "object",
                                    "properties": {
                                        "algorithm": {"const": "sha-256"},
                                        "value": {
                                            "type": "string",
                                            "pattern": "^[A-Za-z0-9_-]{43}$",
                                        },
                                    },
                                    "required": ["algorithm", "value"],
                                    "additionalProperties": False,
                                },
                            },
                            "required": ["id", "mimeType", "size", "digest"],
                            "additionalProperties": False,
                        },
                    },
                },
                "required": ["label", "files"],
                "additionalProperties": False,
            },
        ),
        uploads.import_note,
        extension=FILES,
    )
    return server, Route("/uploads/{ticket}", uploads.put, methods=["PUT"])
