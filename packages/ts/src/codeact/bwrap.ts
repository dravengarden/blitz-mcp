import { existsSync } from "node:fs";
import { isAbsolute } from "node:path";
import { cgroupFactory, type CgroupLimits } from "./cgroup.js";
import { seccompFilter } from "./seccomp.js";
import type { RunnerCommand, WrappedCommand } from "./subprocess.js";

export interface BwrapOptions {
  /** Absolute path of bubblewrap; the runner's environment has no PATH. */
  readonly bwrapPath: string;
  /**
   * Host paths the program may read, besides Node and the runner's own code.
   * Default: those of `/nix/store`, `/usr`, `/lib` and `/lib64` that exist, which
   * hold the shared libraries of Node. Never list a path that holds secrets.
   */
  readonly readOnlyPaths?: readonly string[];
  /**
   * Limit each program's memory and processes with its own cgroup. Without this
   * a program can exhaust the memory of the host. Throws if it is not delegated.
   */
  readonly limits?: CgroupLimits;
}

const JOIN = 'echo 0 > "$1" && shift && exec "$@"';

/**
 * A `wrap` for `SubprocessRunner` that starts the child in new Linux user, mount,
 * PID, network, IPC, UTS and cgroup namespaces, with a read-only file system, no
 * capabilities and a seccomp filter. Supports x64 and arm64.
 *
 * The filter lists what is refused, so the rest of the kernel stays reachable.
 * For programs from a determined adversary prefer a virtual machine.
 */
export function bwrapSandbox(options: BwrapOptions): (command: RunnerCommand) => WrappedCommand {
  const { bwrapPath } = options;
  const paths =
    options.readOnlyPaths ??
    ["/nix/store", "/usr", "/lib", "/lib64"].filter((path) => existsSync(path));
  if (![bwrapPath, ...paths].every(isAbsolute))
    throw new TypeError("bwrap sandbox paths must be absolute");
  const filter = seccompFilter(process.arch);
  const createCgroup = options.limits && cgroupFactory(options.limits);
  const readOnly = (path: string): string[] => ["--ro-bind", path, path];
  return ({ command, args, codeDirectory }) => {
    if (!isAbsolute(command)) throw new TypeError("The sandboxed Node path must be absolute");
    const sandbox = [
      "--unshare-all",
      "--die-with-parent",
      "--new-session",
      "--clearenv",
      "--cap-drop",
      "ALL",
      ...paths.flatMap(readOnly),
      ...readOnly(command),
      ...readOnly(codeDirectory),
      "--proc",
      "/proc",
      "--remount-ro",
      "/",
      "--seccomp",
      "3",
      "--",
      command,
      ...args,
    ];
    if (createCgroup === undefined) return { command: bwrapPath, args: sandbox, input: filter };
    const cgroup = createCgroup();
    return {
      // Join before bwrap starts, so that no process of the program is ever outside.
      command: "/bin/sh",
      args: ["-c", JOIN, "sh", cgroup.procs, bwrapPath, ...sandbox],
      input: filter,
      release: cgroup.remove,
    };
  };
}
