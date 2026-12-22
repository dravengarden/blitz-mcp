import { randomUUID } from "node:crypto";
import { mkdirSync, rmdirSync, writeFileSync } from "node:fs";
import { isAbsolute, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

export interface CgroupLimits {
  /**
   * Absolute path of a delegated cgroup v2 directory without processes of its own,
   * for example `/sys/fs/cgroup/system.slice/my-server.service` for a systemd
   * service with `Delegate=yes` and `DelegateSubgroup=server`. The server must be
   * in a cgroup below it.
   */
  readonly parent: string;
  /** Hard limit for the whole program, including V8 and buffers. At least 64 MiB. */
  readonly memoryBytes: number;
  /** Processes and threads. Node itself needs about a dozen. Default 64. */
  readonly maxProcesses?: number;
}
export interface Cgroup {
  /** Writing "0" here moves the writer into the group. */
  readonly procs: string;
  /** Kill what is left and remove the group. */
  readonly remove: () => Promise<void>;
}

/** Check delegation once, then create one group per program. */
export function cgroupFactory(limits: CgroupLimits): () => Cgroup {
  const { parent, memoryBytes, maxProcesses = 64 } = limits;
  if (!isAbsolute(parent)) throw new TypeError("The parent cgroup must be an absolute path");
  if (!Number.isSafeInteger(memoryBytes) || memoryBytes < 64 * 1024 * 1024)
    throw new RangeError("Invalid memory limit");
  if (!Number.isSafeInteger(maxProcesses) || maxProcesses < 16)
    throw new RangeError("Invalid process limit");
  try {
    writeFileSync(join(parent, "cgroup.subtree_control"), "+memory +pids");
  } catch (cause) {
    throw new Error(`Memory and process limits need a delegated cgroup at ${parent}`, { cause });
  }
  return () => {
    const path = join(parent, `blitz-${randomUUID()}`);
    const set = (name: string, value: number): void =>
      writeFileSync(join(path, name), String(value));
    const remove = async (): Promise<void> => {
      // The kernel empties a killed group asynchronously.
      for (let attempt = 0; attempt < 100; attempt++) {
        try {
          rmdirSync(path);
          return;
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
        }
        try {
          set("cgroup.kill", 1);
        } catch {
          // Removed or already empty; the next attempt tells.
        }
        await sleep(10);
      }
    };
    mkdirSync(path);
    try {
      set("memory.max", memoryBytes);
      set("memory.oom.group", 1);
      set("pids.max", maxProcesses);
      try {
        set("memory.swap.max", 0);
      } catch (error) {
        // The file is absent on a kernel without swap accounting.
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
    } catch (error) {
      void remove();
      throw error;
    }
    return { procs: join(path, "cgroup.procs"), remove };
  };
}
