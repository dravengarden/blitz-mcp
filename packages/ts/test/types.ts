import { z } from "zod";
import { createServer } from "../src/server.js";
import { inputSchema, outputSchema, registerTypedTool } from "../src/schemas.js";
import {
  resourceUri,
  skillUri,
  taskId,
  continuationToken,
  sha256Digest,
  subscriptionId,
} from "../src/types.js";
import type {
  ResourceUri,
  SkillUri,
  TaskId,
  ContinuationToken,
  Sha256Digest,
  SubscriptionId,
} from "../src/types.js";
import { UriTemplate, registerTemplateResource } from "../src/resources.js";
import type { TemplateParameterNames } from "../src/resources.js";
import { readMethod } from "../src/codeact/index.js";

const server = createServer({ name: "sample", version: "2.0.0" });
const input = inputSchema({ count: z.number().int(), title: z.string().optional() });
const output = outputSchema(z.object({ doubled: z.number() }));
registerTypedTool(
  server,
  "double",
  { inputSchema: input, outputSchema: output },
  ({ count, title }) => {
    const checkedCount: number = count;
    const checkedTitle: string | undefined = title;
    void checkedTitle;
    // @ts-expect-error not an input field
    const bad = count.length;
    void bad;
    return { doubled: checkedCount * 2 };
  },
);
registerTypedTool(server, "incorrect", { inputSchema: input, outputSchema: output }, () => ({
  // @ts-expect-error output must conform to the registered Zod output type
  doubled: "wrong",
}));

type Names =
  TemplateParameterNames<"mem://samples/{file:4}{/parts*}{?start,limit}{&fields*}{;mode}{#fragment}">;
const name: Names = "parts";
void name;
// @ts-expect-error varspec modifiers do not appear in the inferred variable name
const badName: Names = "parts*";
void badName;

const template = new UriTemplate("mem://samples/reports/{file}{?start,limit}");
template.expand({ file: "report.txt", start: 1, limit: 2 });
// @ts-expect-error unrelated variables are not accepted by a literal template
template.expand({ typo: "report.txt" });
registerTemplateResource(
  server,
  "report",
  template,
  { root: resourceUri("mem://samples/reports"), maxBytes: 10 },
  (parameters) => {
    const file = parameters.file;
    // @ts-expect-error a callback receives only parameters declared by that template
    const unrelated = parameters.other;
    void unrelated;
    return { text: String(file) };
  },
);

const resource: ResourceUri = resourceUri("mem://samples/report.txt");
const skill: SkillUri = skillUri("skill://sample-notes/SKILL.md");
const task: TaskId = taskId("sample-task");
const state: ContinuationToken = continuationToken("sample-state");
const digest: Sha256Digest = sha256Digest("sha256:" + "0".repeat(64));
const subscription: SubscriptionId = subscriptionId(1);
void [resource, skill, task, state, digest, subscription];
// @ts-expect-error raw strings cannot masquerade as branded IDs
const rawTask: TaskId = "sample-task";
// @ts-expect-error resource and skill namespaces have distinct types
const wrongUri: SkillUri = resource;
// @ts-expect-error continuation state is not a task
const wrongTask: TaskId = state;
// @ts-expect-error a subscription ID is not an ordinary task ID
const wrongSubscription: SubscriptionId = task;
// @ts-expect-error a resource URI is not a digest
const wrongDigest: Sha256Digest = resource;
void [rawTask, wrongUri, wrongTask, wrongSubscription, wrongDigest];

const methodBase = {
  summary: "Double",
  input: z.object({ count: z.number() }),
  output: z.object({ doubled: z.number() }),
  example: "return await sdk.math.double({ count: 1 })",
};
readMethod({
  ...methodBase,
  effect: "read",
  handler: ({ count }) => ({ doubled: count * 2 }),
});
readMethod({
  ...methodBase,
  effect: "read",
  // @ts-expect-error a handler must return the declared output
  handler: () => ({ doubled: "wrong" }),
});
readMethod({
  ...methodBase,
  // @ts-expect-error write methods cannot be bound into a program
  effect: "write",
  handler: () => ({ doubled: 1 }),
});
