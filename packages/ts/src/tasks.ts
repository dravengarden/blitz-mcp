import { randomUUID } from "node:crypto";
import type { DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";
import {
  isSpecType,
  type McpServer,
  type ServerContext,
  type CallToolResult,
} from "@modelcontextprotocol/server";
import {
  isJSONRPCErrorResponse,
  isJSONRPCResultResponse,
  ProtocolError,
  type Client,
  type Transport,
  type TransportSendOptions,
  type JSONRPCMessage,
  type Implementation,
  type ClientCapabilities,
  type RequestOptions,
} from "@modelcontextprotocol/client";
import { z } from "zod";
import { connectClient, createClient, type ClientOptions } from "./client.js";
import { compileApplicationSchema } from "./internal/json-schema.js";
import { clientHasExtension } from "./internal/data.js";
import {
  canonicalJson,
  isRecord,
  taskId,
  taskIdSchema,
  PROTOCOL_VERSION,
  MCP_NAMESPACE,
  type Awaitable,
  type TaskId,
  type Outcome,
} from "./types.js";

export const TASKS_EXTENSION = "io.modelcontextprotocol/tasks" as const;

export type TaskStatus = "working" | "input_required" | "completed" | "failed" | "cancelled";
export interface Task {
  taskId: TaskId;
  status: TaskStatus;
  createdAt: string;
  lastUpdatedAt: string;
  ttlMs: number | null;
  pollIntervalMs?: number | undefined;
  statusMessage?: string | undefined;
}
const taskShape = {
  taskId: taskIdSchema,
  createdAt: z.iso.datetime({ offset: true }),
  lastUpdatedAt: z.iso.datetime({ offset: true }),
  ttlMs: z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER).nullable(),
  pollIntervalMs: z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER).optional(),
  statusMessage: z.string().optional(),
};
const statuses = z.enum(["working", "input_required", "completed", "failed", "cancelled"]);
export const taskSchema: z.ZodType<Task> = z.object({ ...taskShape, status: statuses });
export interface CreateTaskResult extends Task {
  resultType: "task";
}
export const createTaskResultSchema: z.ZodType<CreateTaskResult> = z.looseObject({
  ...taskShape,
  status: statuses,
  resultType: z.literal("task"),
});

export interface FormElicitation {
  mode?: "form" | undefined;
  message: string;
  requestedSchema: {
    type: "object";
    properties: Record<
      string,
      | { type: "string" | "integer" | "number" | "boolean" }
      | { type: "array"; items: { type: "string" } }
    >;
    required?: string[] | undefined;
  };
}
export interface UrlElicitation {
  mode: "url";
  message: string;
  url: string;
}
export type TaskInputRequest = {
  method: "elicitation/create";
  params: FormElicitation | UrlElicitation;
};
export type TaskInputRequests = Record<string, TaskInputRequest>;
export interface TaskInputResponse {
  action: "accept" | "decline" | "cancel";
  content?: Record<string, string | number | boolean | string[]> | undefined;
}
export type TaskInputResponses = Record<string, TaskInputResponse>;
export const taskInputRequestsSchema: z.ZodType<TaskInputRequests> = z.record(
  z.string().min(1),
  z.object({
    method: z.literal("elicitation/create"),
    params: z.union([
      z.looseObject({
        mode: z.literal("form").optional(),
        message: z.string().min(1),
        _meta: z.never().optional(),
        requestedSchema: z.looseObject({
          type: z.literal("object"),
          properties: z.record(
            z.string(),
            z.union([
              z.looseObject({ type: z.enum(["string", "integer", "number", "boolean"]) }),
              z.looseObject({
                type: z.literal("array"),
                items: z.looseObject({ type: z.literal("string") }),
              }),
            ]),
          ),
          required: z
            .array(z.string())
            .refine((items) => new Set(items).size === items.length)
            .optional(),
        }),
      }),
      z.looseObject({
        mode: z.literal("url"),
        message: z.string().min(1),
        url: z.url().refine((value) => /^https:\/\/[^\s]+$/u.test(value)),
        _meta: z.never().optional(),
      }),
    ]),
  }),
);
export const taskInputResponsesSchema: z.ZodType<TaskInputResponses> = z.record(
  z.string().min(1),
  z.looseObject({
    action: z.enum(["accept", "decline", "cancel"]),
    content: z
      .record(z.string(), z.union([z.string(), z.number().int(), z.boolean(), z.array(z.string())]))
      .optional(),
    _meta: z.never().optional(),
    method: z.never().optional(),
    result: z.never().optional(),
  }),
);

export type TaskCompleteResult = CallToolResult & { resultType: "complete" };
export const taskCompleteResultSchema: z.ZodType<TaskCompleteResult> = z.custom<TaskCompleteResult>(
  (value) =>
    isRecord(value) &&
    value.resultType === "complete" &&
    Array.isArray(value.content) &&
    isSpecType.CallToolResult(value),
);
export interface TaskError {
  code: number;
  message: string;
  data?: unknown;
}
export type DetailedTask = Omit<Task, "status"> &
  (
    | { status: "working" | "cancelled"; inputRequests?: never; result?: never; error?: never }
    | { status: "input_required"; inputRequests: TaskInputRequests; result?: never; error?: never }
    | { status: "completed"; result: TaskCompleteResult; inputRequests?: never; error?: never }
    | { status: "failed"; error: TaskError; result?: never; inputRequests?: never }
  );
// Parse through a status-specific branch rather than accepting contradictory payloads.
const noInput = z.never().optional();
const noResult = z.never().optional();
const noError = z.never().optional();
const detailedTask = z.discriminatedUnion("status", [
  z.object({
    ...taskShape,
    status: z.literal("working"),
    inputRequests: noInput,
    result: noResult,
    error: noError,
  }),
  z.object({
    ...taskShape,
    status: z.literal("cancelled"),
    inputRequests: noInput,
    result: noResult,
    error: noError,
  }),
  z.object({
    ...taskShape,
    status: z.literal("input_required"),
    inputRequests: taskInputRequestsSchema,
    result: noResult,
    error: noError,
  }),
  z.object({
    ...taskShape,
    status: z.literal("completed"),
    result: taskCompleteResultSchema,
    inputRequests: noInput,
    error: noError,
  }),
  z.object({
    ...taskShape,
    status: z.literal("failed"),
    error: z.looseObject({
      code: z.number().int(),
      message: z.string(),
      data: z.unknown().optional(),
    }),
    result: noResult,
    inputRequests: noInput,
  }),
]);
export const detailedTaskSchema: z.ZodType<DetailedTask> = detailedTask.transform(
  (value): DetailedTask => {
    // Drop absent status-specific properties for exact optional property semantics.
    const { inputRequests: _inputRequests, result: _result, error: _error, ...base } = value;
    switch (value.status) {
      case "input_required":
        return { ...base, status: value.status, inputRequests: value.inputRequests };
      case "completed":
        return { ...base, status: value.status, result: value.result };
      case "failed":
        return { ...base, status: value.status, error: value.error };
      default:
        return { ...base, status: value.status };
    }
  },
);
export type GetTaskResult = DetailedTask & { resultType: "complete" };

export interface TaskState {
  status: TaskStatus;
  cancelRequested: boolean;
}
export type TaskAction =
  | { event: "tasks/get" | "tasks/cancel" | "cancel_ack" | "request_input" | "complete" | "fail" }
  | { event: "tasks/update"; pending: readonly string[]; inputResponses: TaskInputResponses };
export interface TaskTransition extends TaskState {
  accepted: boolean;
}

export function isTerminal(status: TaskStatus): boolean {
  return status === "completed" || status === "cancelled" || status === "failed";
}
export function transitionTask(state: TaskState, action: TaskAction): TaskTransition {
  const { status, cancelRequested } = state;
  const same = (accepted: boolean): TaskTransition => ({ accepted, status, cancelRequested });
  if (action.event === "tasks/get") return same(true);
  if (isTerminal(status)) return same(false);
  switch (action.event) {
    case "tasks/cancel":
      return { ...same(true), cancelRequested: true };
    case "cancel_ack":
      return cancelRequested ? { ...same(true), status: "cancelled" } : same(false);
    case "request_input":
      return status === "working" && !cancelRequested
        ? { ...same(true), status: "input_required" }
        : same(false);
    case "tasks/update": {
      const keys = Object.keys(action.inputResponses);
      return status === "input_required" &&
        !cancelRequested &&
        keys.length === new Set(action.pending).size &&
        action.pending.every((key) => Object.hasOwn(action.inputResponses, key))
        ? { ...same(true), status: "working" }
        : same(false);
    }
    case "complete":
      return status === "working" ? { ...same(true), status: "completed" } : same(false);
    case "fail":
      return { ...same(true), status: "failed" };
  }
}

export function createTaskResult(
  task: Task,
  capabilities: { extensions?: object | undefined },
  durable: boolean,
):
  | CreateTaskResult
  | Outcome<Record<never, never>, "missing_client_capability" | "task_not_durable"> {
  if (!Object.hasOwn(capabilities.extensions ?? {}, TASKS_EXTENSION))
    return { ok: false, reason: "missing_client_capability" };
  if (!durable) return { ok: false, reason: "task_not_durable" };
  return { resultType: "task", ...taskSchema.parse(task) };
}

export interface TaskRecord {
  revision: number;
  principal: string;
  task: DetailedTask;
  cancelRequested: boolean;
  inputResponses?: TaskInputResponses | undefined;
}
const recordSchema = z.object({
  revision: z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER),
  principal: z.string().min(1),
  task: detailedTaskSchema,
  cancelRequested: z.boolean(),
  inputResponses: taskInputResponsesSchema.optional(),
});

/** Store operations are atomic per task ID. CAS prevents concurrent terminal-state resurrection. */
export interface TaskStore {
  insert(record: TaskRecord): Awaitable<boolean>;
  read(id: TaskId): Awaitable<TaskRecord | undefined>;
  compareAndSwap(id: TaskId, expectedRevision: number, next: TaskRecord): Awaitable<boolean>;
}

export class MemoryTaskStore implements TaskStore {
  readonly #records = new Map<TaskId, TaskRecord>();
  insert(record: TaskRecord): boolean {
    const value = recordSchema.parse(record);
    if (this.#records.has(value.task.taskId)) return false;
    this.#records.set(value.task.taskId, structuredClone(value));
    return true;
  }
  read(id: TaskId): TaskRecord | undefined {
    const value = this.#records.get(id);
    return value === undefined ? undefined : structuredClone(value);
  }
  compareAndSwap(id: TaskId, expectedRevision: number, next: TaskRecord): boolean {
    const previous = this.#records.get(id);
    if (!previous || previous.revision !== expectedRevision) return false;
    const value = recordSchema.parse(next);
    if (
      value.task.taskId !== id ||
      value.revision !== expectedRevision + 1 ||
      value.principal !== previous.principal
    )
      throw new TypeError("Invalid task revision");
    this.#records.set(id, structuredClone(value));
    return true;
  }
}

/** Node's built-in SQLite, loaded only when this optional adapter is opened. */
export class SqliteTaskStore implements TaskStore {
  readonly #db: DatabaseSync;
  private constructor(database: DatabaseSync) {
    this.#db = database;
    this.#db.exec(
      "CREATE TABLE IF NOT EXISTS blitz_tasks (id TEXT PRIMARY KEY, principal TEXT NOT NULL, revision INTEGER NOT NULL, value TEXT NOT NULL)",
    );
  }
  static async open(path: string): Promise<SqliteTaskStore> {
    const { DatabaseSync } = await import("node:sqlite");
    const db = new DatabaseSync(path);
    try {
      return new SqliteTaskStore(db);
    } catch (error) {
      db.close();
      throw error;
    }
  }
  insert(record: TaskRecord): boolean {
    const value = recordSchema.parse(record);
    const result = this.#db
      .prepare(
        "INSERT INTO blitz_tasks (id, principal, revision, value) VALUES (?, ?, ?, ?) ON CONFLICT(id) DO NOTHING",
      )
      .run(value.task.taskId, value.principal, value.revision, canonicalJson(value));
    return Number(result.changes) === 1;
  }
  read(id: TaskId): TaskRecord | undefined {
    const row = this.#db.prepare("SELECT value FROM blitz_tasks WHERE id = ?").get(id);
    if (!row) return undefined;
    if (typeof row.value !== "string") throw new Error("Invalid stored task");
    return recordSchema.parse(JSON.parse(row.value));
  }
  compareAndSwap(id: TaskId, expectedRevision: number, next: TaskRecord): boolean {
    const value = recordSchema.parse(next);
    if (value.task.taskId !== id || value.revision !== expectedRevision + 1)
      throw new TypeError("Invalid task revision");
    const result = this.#db
      .prepare(
        "UPDATE blitz_tasks SET revision = ?, value = ? WHERE id = ? AND principal = ? AND revision = ?",
      )
      .run(value.revision, canonicalJson(value), id, value.principal, expectedRevision);
    return Number(result.changes) === 1;
  }
  close(): void {
    this.#db.close();
  }
}

export interface TaskManagerOptions {
  now?: () => number;
  id?: () => TaskId;
}
export interface StartTaskOptions {
  ttlMs: number | null;
  pollIntervalMs?: number;
  statusMessage?: string;
}
export class TaskManager {
  readonly #store: TaskStore;
  readonly #now: () => number;
  readonly #id: () => TaskId;
  constructor(store: TaskStore, options: TaskManagerOptions = {}) {
    this.#store = store;
    this.#now = options.now ?? Date.now;
    this.#id = options.id ?? (() => taskId(randomUUID()));
  }
  /** Creation is returned only after the store confirms persistence. */
  async create(principal: string, options: StartTaskOptions): Promise<CreateTaskResult> {
    if (!principal) throw new TypeError("Missing task authorization context");
    const timestamp = new Date(this.#now()).toISOString();
    const task = detailedTaskSchema.parse({
      ...options,
      status: "working",
      taskId: this.#id(),
      createdAt: timestamp,
      lastUpdatedAt: timestamp,
    });
    if (!(await this.#store.insert({ task, principal, revision: 0, cancelRequested: false })))
      throw new Error("Task identifier already exists");
    return { ...taskSchema.parse(task), resultType: "task" };
  }
  async #owned(id: TaskId, principal: string): Promise<TaskRecord> {
    const record = await this.#store.read(id);
    if (
      !record ||
      record.principal !== principal ||
      (record.task.ttlMs !== null &&
        this.#now() - Date.parse(record.task.createdAt) >= record.task.ttlMs)
    )
      throw new ProtocolError(-32602, "Task not found");
    return record;
  }
  async get(id: TaskId, principal: string): Promise<TaskRecord> {
    return this.#owned(id, principal);
  }
  async #mutate(
    id: TaskId,
    principal: string,
    action: (record: TaskRecord) => {
      decision: TaskAction;
      fields?: Partial<Pick<TaskRecord, "inputResponses">>;
      detail: Partial<DetailedTask>;
    },
  ): Promise<TaskRecord> {
    for (let attempt = 0; attempt < 32; attempt++) {
      const record = await this.#owned(id, principal);
      const { decision, fields, detail } = action(record);
      const result = transitionTask(
        { status: record.task.status, cancelRequested: record.cancelRequested },
        decision,
      );
      if (!result.accepted) throw new ProtocolError(-32602, "Invalid task transition");
      const base = taskSchema.parse(record.task);
      const status = result.status;
      const { inputResponses: previousResponses, ...recordBase } = record;
      const responses =
        decision.event === "request_input"
          ? undefined
          : (fields?.inputResponses ?? previousResponses);
      const next = recordSchema.parse({
        ...recordBase,
        ...(responses !== undefined ? { inputResponses: responses } : {}),
        revision: record.revision + 1,
        cancelRequested: result.cancelRequested,
        task: {
          ...base,
          ...(status === record.task.status ? record.task : {}),
          ...detail,
          status,
          lastUpdatedAt: new Date(this.#now()).toISOString(),
        },
      });
      if (await this.#store.compareAndSwap(id, record.revision, next)) return next;
    }
    throw new Error("Task update contention");
  }
  requestInput(id: TaskId, principal: string, requests: TaskInputRequests): Promise<TaskRecord> {
    const inputRequests = taskInputRequestsSchema.parse(requests);
    if (Object.keys(inputRequests).length === 0)
      throw new ProtocolError(-32602, "Missing task input requests");
    return this.#mutate(id, principal, () => ({
      decision: { event: "request_input" },
      detail: { inputRequests },
    }));
  }
  update(id: TaskId, principal: string, input: TaskInputResponses): Promise<TaskRecord> {
    const inputResponses = taskInputResponsesSchema.parse(input);
    return this.#mutate(id, principal, (record) => {
      if (record.task.status === "input_required") {
        for (const [key, response] of Object.entries(inputResponses)) {
          const request = record.task.inputRequests[key];
          if (!request) throw new ProtocolError(-32602, "Unexpected task input response");
          if (response.action === "accept" && request.params.mode !== "url") {
            const validate = compileApplicationSchema(request.params.requestedSchema);
            if (validate(response.content ?? {}) !== true)
              throw new ProtocolError(-32602, "Invalid task input response");
          }
        }
      }
      return {
        decision: {
          event: "tasks/update",
          pending:
            record.task.status === "input_required" ? Object.keys(record.task.inputRequests) : [],
          inputResponses,
        },
        fields: { inputResponses },
        detail: {},
      };
    });
  }
  cancel(id: TaskId, principal: string): Promise<TaskRecord> {
    return this.#mutate(id, principal, () => ({ decision: { event: "tasks/cancel" }, detail: {} }));
  }
  acknowledgeCancellation(id: TaskId, principal: string): Promise<TaskRecord> {
    return this.#mutate(id, principal, () => ({ decision: { event: "cancel_ack" }, detail: {} }));
  }
  complete(id: TaskId, principal: string, result: TaskCompleteResult): Promise<TaskRecord> {
    return this.#mutate(id, principal, () => ({
      decision: { event: "complete" },
      detail: { result: taskCompleteResultSchema.parse(result) },
    }));
  }
  fail(id: TaskId, principal: string, error: TaskError): Promise<TaskRecord> {
    return this.#mutate(id, principal, () => ({ decision: { event: "fail" }, detail: { error } }));
  }
}
export type TaskPrincipal = (context: ServerContext) => string;

/** Install only when a task store and a trusted principal resolver are available. */
export function attachTasks(
  server: McpServer,
  manager: TaskManager,
  principal: TaskPrincipal,
): void {
  const sdk = server.server;
  sdk.registerCapabilities({ extensions: { [TASKS_EXTENSION]: {} } });
  const params = z.object({ taskId: taskIdSchema });
  const requirePrincipal = (context: ServerContext): string => {
    if (!clientHasExtension(context, TASKS_EXTENSION))
      throw new ProtocolError(-32602, "Tasks extension required");
    return principal(context);
  };
  sdk.setRequestHandler("tasks/get", { params }, async ({ taskId }, ctx) => {
    const record = await manager.get(taskId, requirePrincipal(ctx));
    return { ...record.task };
  });
  sdk.setRequestHandler("tasks/update", { params }, async ({ taskId }, ctx) => {
    await manager.update(
      taskId,
      requirePrincipal(ctx),
      taskInputResponsesSchema.parse(ctx.mcpReq.inputResponses),
    );
    return {};
  });
  sdk.setRequestHandler("tasks/cancel", { params }, async ({ taskId }, ctx) => {
    await manager.cancel(taskId, requirePrincipal(ctx));
    return {};
  });
}

/**
 * Create a server-directed task from a tool handler. The SDK's tools/call
 * handler expects a content array even for extension results; an empty one
 * is harmless on the wire (the task's discriminator remains authoritative).
 */
export async function startTask(
  manager: TaskManager,
  context: ServerContext,
  principal: TaskPrincipal,
  options: StartTaskOptions,
): Promise<CreateTaskResult & CallToolResult> {
  if (!clientHasExtension(context, TASKS_EXTENSION))
    throw new ProtocolError(-32602, "Tasks extension required");
  return { ...(await manager.create(principal(context), options)), content: [] };
}

/**
 * SDK 2.4's request decoder recognizes complete and input_required but not
 * resultType: task. This opt-in transport adapter demultiplexes only task
 * start responses using standard JSON-RPC IDs. All other requests, including
 * task polling/update/cancel, stay on the SDK protocol/client path.
 */
const startPrefix = "blitz-task:";
type Pending = { resolve: (value: unknown) => void; reject: (error: unknown) => void };
class TaskStartTransport implements Transport {
  readonly #inner: Transport;
  readonly #pending = new Map<string, Pending>();
  onclose?: Transport["onclose"];
  onerror?: Transport["onerror"];
  onmessage?: Transport["onmessage"];
  constructor(inner: Transport) {
    this.#inner = inner;
  }
  get hasPerRequestStream(): boolean {
    return this.#inner.hasPerRequestStream === true;
  }
  setProtocolVersion(version: string): void {
    this.#inner.setProtocolVersion?.(version);
  }
  setSupportedProtocolVersions(versions: string[]): void {
    this.#inner.setSupportedProtocolVersions?.(versions);
  }
  async start(): Promise<void> {
    this.#inner.onmessage = (message, extra) => {
      if (
        (isJSONRPCResultResponse(message) || isJSONRPCErrorResponse(message)) &&
        typeof message.id === "string" &&
        message.id.startsWith(startPrefix)
      ) {
        const pending = this.#pending.get(message.id);
        if (isJSONRPCErrorResponse(message))
          pending?.reject(
            new ProtocolError(message.error.code, message.error.message, message.error.data),
          );
        else pending?.resolve(message.result);
      } else this.onmessage?.(message, extra);
    };
    this.#inner.onerror = (error) => this.onerror?.(error);
    this.#inner.onclose = () => {
      for (const pending of this.#pending.values())
        pending.reject(new Error("Task transport closed"));
      this.#pending.clear();
      this.onclose?.();
    };
    await this.#inner.start();
  }
  send(message: JSONRPCMessage, options?: TransportSendOptions): Promise<void> {
    return this.#inner.send(message, options);
  }
  close(): Promise<void> {
    return this.#inner.close();
  }
  async rawStart(params: Record<string, unknown>, options: RequestOptions = {}): Promise<unknown> {
    const id = startPrefix + randomUUID();
    const timeout = options.timeout ?? 60000;
    if (!Number.isSafeInteger(timeout) || timeout <= 0)
      throw new RangeError("Invalid task request timeout");
    const controller = new AbortController();
    const signal =
      options.signal === undefined
        ? controller.signal
        : AbortSignal.any([controller.signal, options.signal]);
    signal.throwIfAborted();
    const pending = Promise.withResolvers<unknown>();
    const abort = (): void => pending.reject(signal.reason);
    const timer = setTimeout(() => controller.abort(new Error("Task request timed out")), timeout);
    signal.addEventListener("abort", abort, { once: true });
    this.#pending.set(id, pending);
    try {
      void this.#inner
        .send(
          { jsonrpc: "2.0", method: "tools/call", id, params },
          {
            requestSignal: signal,
            onRequestStreamEnd: () => pending.reject(new Error("Task response stream closed")),
          },
        )
        .catch(pending.reject);
      return await pending.promise;
    } finally {
      this.#pending.delete(id);
      clearTimeout(timer);
      signal.removeEventListener("abort", abort);
      controller.abort();
    }
  }
}

export interface TaskStartInputRequired {
  resultType: "input_required";
  inputRequests?: TaskInputRequests | undefined;
  requestState?: string | undefined;
}
const taskStartInputSchema: z.ZodType<TaskStartInputRequired> = z
  .looseObject({
    resultType: z.literal("input_required"),
    inputRequests: taskInputRequestsSchema.optional(),
    requestState: z.string().min(1).optional(),
  })
  .refine((result) => !!result.requestState || Object.keys(result.inputRequests ?? {}).length > 0);
export type TaskStartResult = CreateTaskResult | TaskCompleteResult | TaskStartInputRequired;
export interface TaskCallParams {
  name: string;
  arguments?: Record<string, unknown>;
  _meta?: Record<string, unknown>;
  inputResponses?: TaskInputResponses;
  requestState?: string;
}

export class TaskClient {
  readonly client: Client;
  readonly #transport: TaskStartTransport;
  readonly #info: Implementation;
  readonly #capabilities: ClientCapabilities;
  private constructor(
    client: Client,
    transport: TaskStartTransport,
    info: Implementation,
    capabilities: ClientCapabilities,
  ) {
    this.client = client;
    this.#transport = transport;
    this.#info = info;
    this.#capabilities = capabilities;
  }
  static async connect(
    info: Implementation,
    transport: Transport,
    options: ClientOptions = {},
  ): Promise<TaskClient> {
    const capabilities: ClientCapabilities = {
      ...options.capabilities,
      extensions: { ...options.capabilities?.extensions, [TASKS_EXTENSION]: {} },
    };
    const client = createClient(info, { ...options, capabilities });
    const taskTransport = new TaskStartTransport(transport);
    await connectClient(client, taskTransport);
    if (!Object.hasOwn(client.getServerCapabilities()?.extensions ?? {}, TASKS_EXTENSION)) {
      await client.close();
      throw new Error("Peer does not support the tasks extension");
    }
    return new TaskClient(client, taskTransport, info, capabilities);
  }
  /** Complete and input_required remain distinct outcomes; the latter is manual in the task-aware path. */
  async call(params: TaskCallParams, options?: RequestOptions): Promise<TaskStartResult> {
    const value = await this.#transport.rawStart(
      {
        ...params,
        _meta: {
          ...params._meta,
          [MCP_NAMESPACE + "protocolVersion"]: PROTOCOL_VERSION,
          [MCP_NAMESPACE + "clientInfo"]: this.#info,
          [MCP_NAMESPACE + "clientCapabilities"]: this.#capabilities,
        },
      },
      options,
    );
    if (isRecord(value) && value.resultType === "task") return createTaskResultSchema.parse(value);
    if (isRecord(value) && value.resultType === "input_required")
      return taskStartInputSchema.parse(value);
    return taskCompleteResultSchema.parse(value);
  }
  async get(id: TaskId, options?: RequestOptions): Promise<GetTaskResult> {
    const result = await this.client.request(
      { method: "tasks/get", params: { taskId: id } },
      detailedTaskSchema,
      options,
    );
    if (result.taskId !== id) throw new Error("Task response ID mismatch");
    return { ...result, resultType: "complete" };
  }
  async update(
    id: TaskId,
    inputResponses: TaskInputResponses,
    options?: RequestOptions,
  ): Promise<void> {
    await this.client.request(
      {
        method: "tasks/update",
        params: { taskId: id, inputResponses: taskInputResponsesSchema.parse(inputResponses) },
      },
      z.looseObject({}),
      options,
    );
  }
  async cancel(id: TaskId, options?: RequestOptions): Promise<void> {
    await this.client.request(
      { method: "tasks/cancel", params: { taskId: id } },
      z.looseObject({}),
      options,
    );
  }
  /** Return on input_required or terminal status; never silently approve input. */
  async poll(
    id: TaskId,
    options: { signal?: AbortSignal; maxPolls?: number; intervalMs?: number } = {},
  ): Promise<GetTaskResult> {
    const maxPolls = options.maxPolls ?? 100;
    const interval = options.intervalMs ?? 1000;
    if (
      !Number.isSafeInteger(maxPolls) ||
      maxPolls < 1 ||
      !Number.isSafeInteger(interval) ||
      interval < 0
    )
      throw new RangeError("Invalid polling limits");
    for (let count = 0; count < maxPolls; count++) {
      options.signal?.throwIfAborted();
      const task = await this.get(
        id,
        options.signal === undefined ? {} : { signal: options.signal },
      );
      if (task.status !== "working") return task;
      if (count + 1 < maxPolls)
        await sleep(Math.max(interval, task.pollIntervalMs ?? 0), undefined, {
          signal: options.signal,
        });
    }
    throw new Error("Task polling limit exceeded");
  }
  close(): Promise<void> {
    return this.client.close();
  }
}
