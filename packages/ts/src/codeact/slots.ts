import { failure, type CodeActFailure } from "./errors.js";

/** First-in, first-out admission with a bounded queue. */
export class Slots {
  #free: number;
  readonly #maxQueued: number;
  readonly #waiting = new Set<() => void>();

  constructor(maxConcurrent: number, maxQueued: number) {
    this.#free = maxConcurrent;
    this.#maxQueued = maxQueued;
  }

  /** Resolves to null once admitted; every admission needs one `release`. */
  acquire(waitMs: number, signal?: AbortSignal): Promise<CodeActFailure | null> {
    const cancelled = (): CodeActFailure => failure("aborted", "The request was cancelled");
    const busy = (): CodeActFailure =>
      failure("busy", "Too many programs are running", { hint: "Retry shortly." });
    if (signal?.aborted === true) return Promise.resolve(cancelled());
    if (this.#free > 0) {
      this.#free--;
      return Promise.resolve(null);
    }
    if (this.#waiting.size >= this.#maxQueued) return Promise.resolve(busy());
    return new Promise((resolve) => {
      const settle = (result: CodeActFailure | null): void => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
        this.#waiting.delete(admit);
        resolve(result);
      };
      const admit = (): void => settle(null);
      const abort = (): void => settle(cancelled());
      const timer = setTimeout(() => settle(busy()), waitMs);
      signal?.addEventListener("abort", abort, { once: true });
      this.#waiting.add(admit);
    });
  }

  /** Hand the slot to the longest waiting request, or free it. */
  release(): void {
    const [next] = this.#waiting;
    if (next === undefined) this.#free++;
    else next();
  }
}
