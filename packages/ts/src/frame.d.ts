export declare const MAX_FRAME_BYTES: number;

export type Role = "host" | "sandbox";

export type FrameBody =
  | { type: "call"; call: number; operation: string }
  | { type: "chunk"; call: number; seq: number; data: Uint8Array }
  | { type: "end"; call: number; count: number }
  | { type: "fail"; call: number; code: string };

export interface Frame {
  generation: number;
  role: Role;
  body: FrameBody;
}

export type FrameRefusal =
  | "oversize"
  | "bad_auth"
  | "wrong_role"
  | "stale_generation"
  | "unknown_call"
  | "late"
  | "duplicate"
  | "out_of_order"
  | "incomplete"
  | "id_reuse"
  | "capacity";

export type FrameEvent =
  | { type: "accepted" }
  | { type: "released"; call: number; data: Buffer }
  | { type: "failed"; call: number; code: string };

export declare function mac(secret: Uint8Array, body: Uint8Array): Buffer;
export declare function constantTimeEq(a: Uint8Array, b: Uint8Array): boolean;

export declare class Channel {
  recorded: number;
  constructor(
    generation: number,
    secrets: { host: Uint8Array; sandbox: Uint8Array },
    maxInflight: number,
  );
  static checkLength(len: number): { ok: true; length: number } | { ok: false; refusal: "oversize" };
  open(): { ok: true; call: number } | { ok: false; refusal: "capacity" };
  openAs(id: number): { ok: true } | { ok: false; refusal: "id_reuse" | "capacity" };
  cancel(call: number): boolean;
  disconnect(): void;
  deliver(
    frame: Frame,
    rawBody: Uint8Array,
    tag: Uint8Array,
  ): { ok: true; event: FrameEvent } | { ok: false; refusal: FrameRefusal };
}
