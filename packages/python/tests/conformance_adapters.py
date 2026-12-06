"""Adapters from the shared fixture inputs to the actual public Python APIs.

Only fixture decoding/projection lives here. The behaviors under test come
from blitz_mcp, not the repository's reference checker.
"""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Mapping, Sequence

from mcp import UriTemplate
from pydantic import TypeAdapter

from blitz_mcp.discovery import check_headers, routing_headers, tools_projection
from blitz_mcp.experimental.v2027_03_30 import (
    EventDeduplicator,
    EventOccurrence,
    FileInput,
    Interceptor,
    Variant,
    VariantCatalog,
    check_precondition,
    negotiate,
    order_interceptors,
    plan_uploads,
    validate_cimd_fetch,
)
from blitz_mcp.experimental.v2027_03_30.interceptors import Phase
from blitz_mcp.mrtr import ContinuationClaims, verify_claims
from blitz_mcp.observability import redact, trace_context
from blitz_mcp.protocol import (
    CLIENT_CAPABILITIES_META,
    TASKS,
    CachePolicy,
    JsonObject,
    JsonValue,
    PolicyError,
    RequestContext,
    ResourceUri,
    SkillUri,
    SubscriptionId,
    Tool,
    array,
    boolean,
    integer,
    object_value,
    objects,
    string,
    strings,
    wire,
)
from blitz_mcp.resources import (
    MemoryOverflowStore,
    OverflowMiddleware,
    ResourceContent,
    ResourceDescriptor,
    ResourceRouter,
    SubscriptionFilter,
    TemplateDescriptor,
    TemplateHandler,
    TemplateVariables,
    cache_fresh,
    content_bytes,
    guard_resource,
    notification_frames,
)
from blitz_mcp.security import (
    AccessGrant,
    AuthorizationPolicy,
    CimdFetch,
    authorize,
    check_cimd,
    parse_lockfile,
    validate_authorization_server_metadata,
    validate_cimd_document,
    validate_dpop_shape,
    validate_issuer,
    validate_protected_resource_metadata,
    verify_lockfile,
)
from blitz_mcp.skills import (
    EntryProvider,
    Skill,
    SkillCatalog,
    SkillEntry,
    approval_matches,
    build_manifest,
    directory_children,
    parse_frontmatter,
    verify_file,
)
from blitz_mcp.tasks import TaskEvent, TaskInfo, TaskState, TaskStatus, creation_result
from blitz_mcp.ui import validate_bundle

type Behavior = Callable[[JsonObject], Awaitable[JsonValue]]


def ok(**fields: object) -> JsonObject:
    return object_value({"ok": True, **fields})


def refused(reason: str) -> JsonObject:
    return {"ok": False, "reason": reason}


def context(method: str = "tools/call", principal: str = "tenant-a") -> RequestContext:
    return RequestContext(principal, method, {}, {})


async def skills_frontmatter(data: JsonObject) -> JsonValue:
    return ok(
        frontmatter=wire(
            parse_frontmatter(
                string(data["text"]).encode(),
                string(data["directory"]),
            )
        )
    )


async def skills_manifest(data: JsonObject) -> JsonValue:
    files = {
        name: content_bytes(object_value(contents))
        for name, contents in object_value(data["files"]).items()
    }
    return ok(skill=wire(build_manifest(string(data["skillPath"]), files)))


async def skills_verify(data: JsonObject) -> JsonValue:
    skill = Skill.model_validate(data["skill"])
    verify_file(
        skill, ResourceUri(string(data["uri"])), content_bytes(object_value(data["contents"]))
    )
    return ok()


async def skills_approval(data: JsonObject) -> JsonValue:
    return approval_matches(
        Skill.model_validate(data["approved"]),
        Skill.model_validate(data["current"]),
        string(data["approvedOrigin"]),
        string(data["currentOrigin"]),
    )


async def _unavailable(_ctx: RequestContext, _uri: ResourceUri) -> bytes:
    raise PolicyError("not_found")


async def skills_catalog(data: JsonObject) -> JsonValue:
    entries = [
        SkillEntry(
            Skill.model_validate(entry["skill"]),
            _unavailable,
            frozenset(strings(entry["principals"])) if "principals" in entry else None,
        )
        for entry in objects(data["entries"])
    ]
    catalog = SkillCatalog(
        [EntryProvider(entries, tenant_filtered=boolean(data["tenantFiltered"]))],
        ttl_ms=integer(data["ttlMs"]),
    )
    ctx = context(string(data["method"]), string(data["principal"]))
    if ctx.method == "skills/list":
        return await catalog.list(ctx)
    assert ctx.method == "skills/get"
    return await catalog.get(ctx, SkillUri(string(data["uri"])))


async def skills_directory(data: JsonObject) -> JsonValue:
    return directory_children(
        ResourceUri(string(data["uri"])),
        string(data["mimeType"]),
        [ResourceDescriptor.model_validate(item) for item in objects(data["resources"])],
        CachePolicy.model_validate({"ttlMs": data["ttlMs"], "cacheScope": data["cacheScope"]}),
        directory_read=boolean(data["directoryRead"]),
    )


def _fixed_template(expected: str, contents: JsonObject) -> TemplateHandler:
    async def read(
        _ctx: RequestContext, uri: ResourceUri, _variables: TemplateVariables
    ) -> ResourceContent:
        if uri != expected:
            raise PolicyError("not_found")
        return ResourceContent.model_validate({**contents, "uri": uri})

    return read


async def resources_resolve(data: JsonObject) -> JsonValue:
    router = ResourceRouter()
    for entry in objects(data["static"]):
        router.add_static(
            ResourceContent.model_validate({**object_value(entry["contents"]), "uri": entry["uri"]})
        )
    for entry in objects(data["templates"]):
        template = string(entry["uriTemplate"])
        variables: dict[str, str | Sequence[str]] = {}
        for name, value in object_value(entry["variables"]).items():
            variables[name] = strings(value) if isinstance(value, list) else str(value)
        expected = UriTemplate.parse(template).expand(variables)
        root = ResourceUri(template.split("{", 1)[0].rstrip("/"))
        router.add_template(
            TemplateDescriptor(name="Template", uri_template=template),
            _fixed_template(expected, object_value(entry["contents"])),
            root=root,
        )
    resolved = await router.resolve(context("resources/read"), ResourceUri(string(data["uri"])))
    result = wire(resolved.content)
    del result["uri"]
    return ok(route=resolved.route, contents=result)


async def resources_guard(data: JsonObject) -> JsonValue:
    guard_resource(
        string(data["root"]),
        string(data["uri"]),
        object_value(data["contents"]),
        integer(data["maxBytes"]),
    )
    return ok()


async def resources_overflow(data: JsonObject) -> JsonValue:
    uri = ResourceUri(string(data["uri"]))
    store = MemoryOverflowStore(uri_factory=lambda: uri, clock=lambda: 1000)
    middleware = OverflowMiddleware(store, integer(data["thresholdBytes"]), integer(data["ttlMs"]))
    request = context()
    original = object_value(data["result"])
    result = await middleware.apply(request, original)
    stored = await middleware.read(request, uri) if result != original else None
    return {"result": result, "stored": stored}


async def resources_cache(data: JsonObject) -> JsonValue:
    policy = CachePolicy.model_validate({"ttlMs": data["ttlMs"], "cacheScope": data["cacheScope"]})
    return cache_fresh(
        received_at_ms=integer(data["receivedAtMs"]),
        now_ms=integer(data["nowMs"]),
        ttl_ms=policy.ttl_ms,
        cache_scope=policy.cache_scope,
        cached_for=string(data["cachedFor"]),
        principal=string(data["principal"]),
    )


async def resources_subscription(data: JsonObject) -> JsonValue:
    value = data["id"]
    assert isinstance(value, str | int)
    return array(
        object_value(
            {
                "frames": notification_frames(
                    SubscriptionId(value),
                    SubscriptionFilter.model_validate(data["requested"]),
                    SubscriptionFilter.model_validate(data["supported"]),
                    objects(data["events"]),
                )
            }
        )["frames"]
    )


async def discovery_tools(data: JsonObject) -> JsonValue:
    return tools_projection(objects(data["tools"]), integer(data["schemaBudgetBytes"]))


async def discovery_headers(data: JsonObject) -> JsonValue:
    request = object_value(data["request"])
    expected = routing_headers(string(request["method"]), object_value(request["params"]))
    if "received" in data:
        check_headers(
            expected, {key: string(value) for key, value in object_value(data["received"]).items()}
        )
    return ok(headers=expected)


async def mrtr_continuation(data: JsonObject) -> JsonValue:
    verify_claims(
        ContinuationClaims.model_validate(data["claims"]),
        authenticated=boolean(data["authenticated"]),
        principal=string(data["principal"]),
        method=string(data["method"]),
        name=string(data["name"]),
        now_ms=integer(data["nowMs"]),
    )
    return ok()


async def tasks_transition(data: JsonObject) -> JsonValue:
    state = TaskState(
        TypeAdapter[TaskStatus](TaskStatus).validate_python(data["status"], strict=True),
        boolean(data.get("cancelRequested", False)),
    )
    history: list[JsonValue] = []
    for action in objects(data["actions"]):
        event = TypeAdapter[TaskEvent](TaskEvent).validate_python(action["event"], strict=True)
        accepted = True
        try:
            state = state.transition(
                event,
                pending=frozenset(strings(action.get("pending", []))),
                responses=frozenset(object_value(action.get("inputResponses", {}))),
            )
        except PolicyError:
            accepted = False
        history.append(
            {
                "status": state.status,
                "accepted": accepted,
                "cancelRequested": state.cancel_requested,
            }
        )
    return history


async def tasks_create(data: JsonObject) -> JsonValue:
    request = object_value(data["request"])
    meta = object_value(object_value(request["params"])["_meta"])
    ctx = RequestContext(
        "tenant-a", string(request["method"]), object_value(meta[CLIENT_CAPABILITIES_META]), meta
    )
    return creation_result(
        TaskInfo.model_validate(data["task"]),
        negotiated=ctx.supports(TASKS),
        recorded=boolean(data["durable"]),
    )


async def observability_trace(data: JsonObject) -> JsonValue:
    return ok(_meta=trace_context(object_value(data["_meta"])))


async def observability_redact(data: JsonObject) -> JsonValue:
    return object_value(redact(data))


async def ui_bundle(data: JsonObject) -> JsonValue:
    bundle = object_value(data["bundle"])
    validate_bundle(
        Tool.model_validate(bundle["tool"]),
        ResourceContent.model_validate(bundle["resource"]),
        object_value(bundle["result"]),
        integer(data["summaryBudgetBytes"]),
    )
    return ok()


async def security_authorize(data: JsonObject) -> JsonValue:
    decision = authorize(
        AuthorizationPolicy(
            string(data["resource"]),
            string(data["resourceMetadata"]),
            tuple(strings(data["requiredScopes"])),
        ),
        AccessGrant(
            verified=boolean(data["verified"]),
            audiences=tuple(strings(data["audiences"])),
            scopes=tuple(strings(data["scopes"])),
        ),
    )
    # The fixture contract only carries the step-up challenge header.
    result: JsonObject = {"status": decision.status}
    if decision.error is not None:
        result["error"] = decision.error
    if decision.status == 403 and decision.www_authenticate is not None:
        result["wwwAuthenticate"] = decision.www_authenticate
    return result


async def security_issuer(data: JsonObject) -> JsonValue:
    return validate_issuer(string(data["expectedIssuer"]), string(data["iss"]))


async def security_cimd(data: JsonObject) -> JsonValue:
    check_cimd(
        CimdFetch(
            draft=string(data["draft"]),
            document=object_value(data["document"]),
            requested_id=string(data["requestedId"]),
            fetched_id=string(data["fetchedId"]),
            status=integer(data["status"]),
            redirected=boolean(data["redirected"]),
        )
    )
    return ok()


async def security_lockfile(data: JsonObject) -> JsonValue:
    snapshots = object_value(data["snapshots"])
    return verify_lockfile(parse_lockfile(data["lockfile"]), snapshots).to_json()


# Runtime parsers cross-checked against the JSON Schema for security schema cases.
SECURITY_SCHEMA = "2026-07-28/security.schema.json#/$defs/"
RUNTIME_SCHEMAS: Mapping[str, Callable[[JsonValue], object]] = {
    SECURITY_SCHEMA + "ProtectedResourceMetadata": validate_protected_resource_metadata,
    SECURITY_SCHEMA + "AuthorizationServerMetadata": validate_authorization_server_metadata,
    SECURITY_SCHEMA + "CimdDraft00": validate_cimd_document,
    SECURITY_SCHEMA + "DpopProofShape": validate_dpop_shape,
    SECURITY_SCHEMA + "Lockfile": parse_lockfile,
}


def runtime_valid(schema: str, value: JsonValue) -> bool | None:
    """The runtime parser's verdict for a schema, or ``None`` if none is registered."""
    parse = RUNTIME_SCHEMAS.get(schema)
    if parse is None:
        return None
    try:
        parse(value)
    except PolicyError:
        return False
    return True


async def preview_gate(data: JsonObject) -> JsonValue:
    result = negotiate(
        boolean(data["enabled"]), strings(data["requested"]), strings(data["peerExtensions"])
    )
    return {"protocolVersion": result.protocol_version, "extensions": list(result.extensions)}


async def preview_cimd(data: JsonObject) -> JsonValue:
    validate_cimd_fetch(
        draft=string(data["draft"]),
        document=object_value(data["document"]),
        requested_id=string(data["requestedId"]),
        fetched_id=string(data["fetchedId"]),
        status=integer(data["status"]),
        redirected=boolean(data["redirected"]),
    )
    return ok()


async def preview_files(data: JsonObject) -> JsonValue:
    try:
        files = [FileInput.model_validate(entry) for entry in objects(data["files"])]
    except ValueError:
        return refused("invalid_file")
    return ok(
        uploadIds=plan_uploads(
            files,
            max_size=integer(data["maxSize"]),
            upload_supported=boolean(data["uploadSupported"]),
        )
    )


async def preview_interceptors(data: JsonObject) -> JsonValue:
    validators, mutators = order_interceptors(
        [Interceptor.model_validate(entry) for entry in objects(data["interceptors"])],
        string(data["event"]),
        TypeAdapter[Phase](Phase).validate_python(data["phase"], strict=True),
    )
    return object_value(
        {
            "validators": [item.name for item in validators],
            "mutators": [item.name for item in mutators],
        }
    )


async def preview_events(data: JsonObject) -> JsonValue:
    dedup = EventDeduplicator(
        string(data["name"]), object_value(data["payloadSchema"]), seen=strings(data["seen"])
    )
    events = dedup.filter(
        [EventOccurrence.model_validate(event) for event in objects(data["events"])]
    )
    return object_value({"events": [wire(event) for event in events], "seen": list(dedup.seen)})


async def preview_variants(data: JsonObject) -> JsonValue:
    available = strings(data["availableVariants"])
    catalog = VariantCatalog(
        tuple(Variant(id=name, description="") for name in available),
        {
            name: [Tool.model_validate(tool) for tool in objects(tools)]
            for name, tools in object_value(data["catalogs"]).items()
        },
    )
    selected, tools = catalog.select(string(data["selected"]) if "selected" in data else None)
    return ok(variant=selected, tools=[wire(tool) for tool in tools])


async def preview_filesystems(data: JsonObject) -> JsonValue:
    current = data["currentRevision"]
    check_precondition(
        string(data["method"]),
        string(current) if current is not None else None,
        if_match=string(data["ifMatch"]) if "ifMatch" in data else None,
        if_none_match=string(data["ifNoneMatch"]) if "ifNoneMatch" in data else None,
    )
    return ok()


BEHAVIORS: Mapping[str, Behavior] = {
    "skills.frontmatter": skills_frontmatter,
    "skills.manifest": skills_manifest,
    "skills.verify": skills_verify,
    "skills.approval": skills_approval,
    "skills.catalog": skills_catalog,
    "skills.directory": skills_directory,
    "resources.resolve": resources_resolve,
    "resources.guard": resources_guard,
    "resources.overflow": resources_overflow,
    "resources.cache": resources_cache,
    "resources.subscription": resources_subscription,
    "discovery.tools": discovery_tools,
    "discovery.headers": discovery_headers,
    "mrtr.continuation": mrtr_continuation,
    "tasks.transition": tasks_transition,
    "tasks.create": tasks_create,
    "observability.trace": observability_trace,
    "observability.redact": observability_redact,
    "ui.bundle": ui_bundle,
    "security.authorize": security_authorize,
    "security.issuer": security_issuer,
    "security.cimd": security_cimd,
    "security.lockfile": security_lockfile,
    "experimental-2027-03-30.gate": preview_gate,
    "experimental-2027-03-30.cimd": preview_cimd,
    "experimental-2027-03-30.files": preview_files,
    "experimental-2027-03-30.interceptors": preview_interceptors,
    "experimental-2027-03-30.events": preview_events,
    "experimental-2027-03-30.variants": preview_variants,
    "experimental-2027-03-30.filesystems": preview_filesystems,
}
