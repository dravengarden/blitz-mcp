import type { ChildProcess } from "node:child_process";
import type { Awaitable } from "../types.js";

export interface Lease<T> {
  readonly value: T;
  /** Idempotent. The idle period starts when the last lease is released. */
  release(): void;
}
export interface IdleReaperOptions<T> {
  readonly idleMs: number;
  readonly stop: (value: T, key: string) => Awaitable<void>;
  /** Receives a failed idle stop. The entry is dropped in any case. */
  readonly onStopError?: (error: unknown, key: string) => void;
}
interface Entry<T> {
  readonly value: Promise<T>;
  leases: number;
  timer: NodeJS.Timeout | undefined;
}

/**
 * Shares one lazily started resource per key and stops it once unused for
 * `idleMs`. A leased resource is never reaped. Idle timers do not keep the
 * process alive; call `close` on shutdown.
 */
export class IdleReaper<T> {
  readonly #options: IdleReaperOptions<T>;
  readonly #entries = new Map<string, Entry<T>>();
  readonly #stopping = new Map<string, Promise<void>>();
  #closed = false;

  constructor(options: IdleReaperOptions<T>) {
    if (!Number.isSafeInteger(options.idleMs) || options.idleMs < 1 || options.idleMs > 2 ** 31 - 1)
      throw new RangeError("Invalid idle period");
    this.#options = options;
  }
  get size(): number {
    return this.#entries.size;
  }

  async acquire(key: string, start: () => Promise<T>): Promise<Lease<T>> {
    // Never overlap a replacement with the instance that it replaces.
    for (let stop = this.#stopping.get(key); stop; stop = this.#stopping.get(key))
      await stop.catch(() => undefined);
    if (this.#closed) throw new Error("Idle reaper is closed");
    let entry = this.#entries.get(key);
    if (entry === undefined) {
      entry = { value: Promise.resolve().then(start), leases: 0, timer: undefined };
      this.#entries.set(key, entry);
    }
    const current = entry;
    current.leases++;
    clearTimeout(current.timer);
    let value: T;
    try {
      value = await current.value;
    } catch (error) {
      if (this.#entries.get(key) === current) this.#entries.delete(key);
      throw error;
    }
    let released = false;
    return {
      value,
      release: () => {
        if (released) return;
        released = true;
        if (--current.leases > 0 || this.#entries.get(key) !== current) return;
        current.timer = setTimeout(() => {
          this.#stop(key, current).catch((error: unknown) =>
            this.#options.onStopError?.(error, key),
          );
        }, this.#options.idleMs);
        current.timer.unref();
      },
    };
  }

  /** Drop an entry whose resource ended by itself, so that the next lease restarts it. */
  forget(key: string, value: T): void {
    const entry = this.#entries.get(key);
    void entry?.value.then(
      (current) => {
        if (current !== value || this.#entries.get(key) !== entry) return;
        clearTimeout(entry.timer);
        this.#entries.delete(key);
      },
      () => undefined,
    );
  }

  #stop(key: string, entry: Entry<T>): Promise<void> {
    clearTimeout(entry.timer);
    this.#entries.delete(key);
    const stopping = entry.value
      .then((value) => this.#options.stop(value, key))
      .finally(() => this.#stopping.delete(key));
    this.#stopping.set(key, stopping);
    return stopping;
  }

  /** Stop everything, including leased resources, and refuse new leases. */
  async close(): Promise<void> {
    this.#closed = true;
    const stops = [...this.#entries].map(([key, entry]) => this.#stop(key, entry));
    const results = await Promise.allSettled([...stops, ...this.#stopping.values()]);
    if (results.some((result) => result.status === "rejected"))
      throw new Error("Some brokered resources did not stop cleanly");
  }
}

/** Ask a child to exit, then kill it after the grace period. Resolves once it has exited. */
export async function stopProcess(child: ChildProcess, graceMs: number = 2000): Promise<void> {
  if (child.pid === undefined || child.exitCode !== null || child.signalCode !== null) return;
  await new Promise<void>((resolve) => {
    const timer = setTimeout(() => child.kill("SIGKILL"), graceMs);
    child.once("exit", () => {
      clearTimeout(timer);
      resolve();
    });
    child.kill("SIGTERM");
  });
}
