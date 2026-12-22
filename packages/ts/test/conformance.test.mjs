import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";
import { Ajv2020 } from "ajv/dist/2020.js";
import addFormats from "ajv-formats";
import { canonicalJson, resourceUri, sha256, subscriptionId } from "blitz-mcp";
import * as skills from "blitz-mcp/skills";
import * as resources from "blitz-mcp/resources";
import * as discovery from "blitz-mcp/discovery";
import * as mrtr from "blitz-mcp/mrtr";
import * as tasks from "blitz-mcp/tasks";
import * as observability from "blitz-mcp/observability";
import * as ui from "blitz-mcp/ui";
import * as security from "blitz-mcp/security";
import * as draft from "blitz-mcp/experimental/2027-03-30";
import { evaluate, resolveRegistry } from "./codeact-vectors.mjs";

const specRoot = new URL("../../../spec/", import.meta.url);
const vectorRoot = new URL("../../../conformance/", import.meta.url);
const base = "https://blitz.example/spec/";
const json = (path, root) => JSON.parse(readFileSync(new URL(path, root), "utf8"));
const ajv = new Ajv2020({ strict: false, allErrors: true, validateFormats: true });
addFormats(ajv);
for (const file of readdirSync(specRoot, { recursive: true })) {
  if (file.endsWith(".schema.json")) ajv.addSchema(json(file, specRoot));
}
function validate(schema, value) {
  const validator = ajv.getSchema(base + schema);
  assert.ok(validator, `Missing schema ${schema}`);
  return validator(value);
}
function assertSchema(schema, value, expected) {
  const validator = ajv.getSchema(base + schema);
  assert.ok(validator, `Missing schema ${schema}`);
  assert.equal(validator(value), expected, JSON.stringify(validator.errors));
}
function pointer(document, path) {
  return path
    .slice(1)
    .split("/")
    .reduce((value, key) => value[key.replaceAll("~1", "/").replaceAll("~0", "~")], document);
}
function project(fn, reason, field) {
  try {
    return { ok: true, [field]: fn() };
  } catch {
    return { ok: false, reason };
  }
}

const operations = {
  "skills.frontmatter": (input) =>
    project(
      () => skills.parseFrontmatter(input.text, input.directory),
      "invalid_frontmatter",
      "frontmatter",
    ),
  "skills.manifest": (input) =>
    project(
      () => skills.buildSkillManifest(input.skillPath, input.files),
      "invalid_skill",
      "skill",
    ),
  "skills.verify": (input) => skills.verifySkillFile(input.skill, input.uri, input.contents),
  "skills.approval": (input) =>
    skills.approvalValid(input.approved, input.current, input.approvedOrigin, input.currentOrigin),
  "skills.catalog": (input) =>
    input.method === "skills/list"
      ? skills.listSkills(input.entries, input)
      : skills.getSkill(input.entries, input.uri, input),
  "skills.directory": (input) =>
    skills.directoryChildren(
      input.uri,
      input.mimeType,
      input.directoryRead,
      input.resources,
      input,
    ),
  "resources.resolve": (input) =>
    resources.resolveResource(input.uri, input.static, input.templates),
  "resources.guard": (input) =>
    resources.guardResource(input.root, input.uri, input.contents, input.maxBytes),
  "resources.overflow": (input) =>
    resources.planOverflow(input.result, resourceUri(input.uri), input),
  "resources.cache": resources.cacheFresh,
  "resources.subscription": (input) => {
    const stream = new resources.Subscription(
      subscriptionId(input.id),
      input.requested,
      input.supported,
    );
    return [
      stream.acknowledge(),
      ...input.events.map((event) => stream.event(event)).filter(Boolean),
    ];
  },
  "discovery.tools": (input) => discovery.orderTools(input.tools, input.schemaBudgetBytes),
  "discovery.headers": (input) => discovery.checkRoutingHeaders(input.request, input.received),
  "mrtr.continuation": (input) =>
    mrtr.checkContinuation(input.claims, input.authenticated, input, input.nowMs),
  "tasks.create": (input) =>
    tasks.createTaskResult(
      input.task,
      input.request.params._meta["io.modelcontextprotocol/clientCapabilities"],
      input.durable,
    ),
  "tasks.transition": (input) => {
    let state = { status: input.status, cancelRequested: input.cancelRequested ?? false };
    return input.actions.map((action) => {
      const result = tasks.transitionTask(state, action);
      state = result;
      return result;
    });
  },
  "observability.trace": (input) => observability.propagateTrace(input._meta),
  "observability.redact": observability.telemetryAttributes,
  "ui.bundle": (input) => ui.checkUiBundle(input.bundle, input.summaryBudgetBytes),
  "security.authorize": (input) => {
    const { wwwAuthenticate, ...decision } = security.authorize(input, input);
    // Fixtures carry only the step-up challenge; other challenges are covered by unit tests.
    return decision.status === 403 ? { ...decision, wwwAuthenticate } : decision;
  },
  "security.issuer": (input) => security.validateIssuer(input.expectedIssuer, input.iss),
  "security.cimd": (input) => security.checkCimdFetch(input),
  "security.lockfile": (input) => security.verifyLockfile(input.lockfile, input.snapshots),
  "experimental-2027-03-30.gate": (input) =>
    draft.negotiatePreview({ ...input, preview: input.enabled }),
  "experimental-2027-03-30.cimd": draft.checkCimdFetch,
  "experimental-2027-03-30.files": (input) =>
    draft.planUploads(input.files, input.maxSize, input.uploadSupported),
  "experimental-2027-03-30.interceptors": (input) =>
    draft.orderInterceptors(input.interceptors, input.event, input.phase),
  "experimental-2027-03-30.events": (input) =>
    new draft.EventDeduplicator(input.name, input.payloadSchema, input.seen).accept(input.events),
  "experimental-2027-03-30.variants": (input) =>
    draft.selectVariant(input.availableVariants, input.catalogs, input.selected),
  "experimental-2027-03-30.filesystems": draft.checkRevision,
};

// Structural cases validate the actual shared Draft 2020-12 contracts.
// Also exercise package parsers wherever a corresponding public parser exists.
const runtimeSchemas = {
  "2026-07-28/skills.schema.json#/$defs/Skill": skills.skillSchema,
  "2026-07-28/discovery.schema.json#/$defs/ServerCard": discovery.serverCardSchema,
  "2026-07-28/discovery.schema.json#/$defs/AiCatalog": discovery.aiCatalogSchema,
  "2026-07-28/discovery.schema.json#/$defs/RegistryServer": discovery.registryServerSchema,
  "2026-07-28/tasks.schema.json#/$defs/CreateTaskResult": tasks.createTaskResultSchema,
  "2026-07-28/tasks.schema.json#/$defs/Task": tasks.taskSchema,
  "2026-07-28/tasks.schema.json#/$defs/GetTaskResult": tasks.detailedTaskSchema,
  "2026-07-28/observability.schema.json#/$defs/TraceContext": observability.traceContextSchema,
  "2026-07-28/ui.schema.json#/$defs/UiResource": ui.uiResourceSchema,
  "2026-07-28/security.schema.json#/$defs/ProtectedResourceMetadata":
    security.protectedResourceMetadataSchema,
  "2026-07-28/security.schema.json#/$defs/AuthorizationServerMetadata":
    security.authorizationServerMetadataSchema,
  "2026-07-28/security.schema.json#/$defs/CimdDraft00": security.cimdDraft00Schema,
  "2026-07-28/security.schema.json#/$defs/DpopProofShape": security.dpopProofSchema,
  "2026-07-28/security.schema.json#/$defs/Lockfile": security.lockfileSchema,
  "experimental/2027-03-30/core.schema.json#/$defs/CimdDraft03": draft.cimdDraft03Schema,
  "experimental/2027-03-30/files.schema.json#/$defs/UploadTarget": draft.uploadTargetSchema,
  "experimental/2027-03-30/files.schema.json#/$defs/UploadRequiredResult":
    draft.uploadRequiredSchema,
  "experimental/2027-03-30/interceptors.schema.json#/$defs/ValidationResult":
    draft.validationDecisionSchema,
  "experimental/2027-03-30/interceptors.schema.json#/$defs/MutationResult":
    draft.mutationDecisionSchema,
};
const suiteNames = [
  "skills",
  "resources",
  "discovery",
  "mrtr",
  "tasks",
  "observability",
  "ui",
  "security",
  "codeact",
  "experimental-2027-03-30",
];
const digests = json("digests.json", vectorRoot);
test("every published conformance suite is exercised", () => {
  assert.deepEqual(
    [...suiteNames].sort(),
    Object.keys(digests.files)
      .map((path) => path.split("/")[0])
      .sort(),
  );
});
for (const suiteName of suiteNames) {
  const path = suiteName + "/vectors.json";
  const suite = json(path, vectorRoot);
  test(suiteName + " conformance suite", async (t) => {
    assert.equal(suite.suite, suiteName);
    assert.equal(suite.experimental, suiteName === "experimental-2027-03-30");
    assert.equal(suite.protocolVersion, suite.experimental ? "2027-03-30" : "2026-07-28");
    assert.equal(sha256(canonicalJson(suite)), digests.files[path]);
    assert.ok(validate("conformance.schema.json", suite));
    for (const vector of suite.vectors) {
      await t.test(vector.id, async () => {
        let actual;
        if (vector.operation === "schema") {
          assertSchema(vector.schema, vector.input, vector.expected);
          const runtimeSchema = runtimeSchemas[vector.schema];
          if (runtimeSchema)
            assert.equal(runtimeSchema.safeParse(vector.input).success, vector.expected);
          actual = vector.expected;
        } else if (suiteName === "codeact") {
          actual = await evaluate(vector.operation, resolveRegistry(vector.input, suite.vectors));
          assert.deepEqual(actual, vector.expected);
        } else {
          const operation = operations[vector.operation];
          assert.equal(typeof operation, "function", vector.operation);
          actual = operation(vector.input);
          assert.deepEqual(actual, vector.expected);
        }
        for (const check of vector.checks ?? []) {
          assertSchema(
            check.schema,
            pointer({ input: vector.input, expected: actual }, check.target),
            check.valid,
          );
        }
      });
    }
  });
}
