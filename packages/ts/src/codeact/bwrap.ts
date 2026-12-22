import { existsSync } from "node:fs";
import { isAbsolute } from "node:path";
import type { RunnerCommand } from "./subprocess.js";

export interface BwrapOptions {
  /** Absolute path of bubblewrap; the runner's environment has no PATH. */
  readonly bwrapPath: string;
  /**
   * Host paths the program may read, besides Node and the runner's own code.
   * Default: those of `/nix/store`, `/usr`, `/lib` and `/lib64` that exist, which
   * hold the shared libraries of Node. Never list a path that holds secrets.
   */
  readonly readOnlyPaths?: readonly string[];
}

/**
 * A `wrap` for `SubprocessRunner` that starts the child in new Linux user, mount,
 * PID, network, IPC, UTS and cgroup namespaces with a read-only file system.
 *
 * It removes network and host file access. It applies no seccomp filter and no
 * memory or CPU limit, so the kernel remains exposed: add a cgroup, and seccomp
 * or a VM, before running programs from an adversary.
 */
export function bwrapSandbox(
  options: BwrapOptions,
): (command: RunnerCommand) => Pick<RunnerCommand, "command" | "args"> {
  const { bwrapPath } = options;
  const paths =
    options.readOnlyPaths ??
    ["/nix/store", "/usr", "/lib", "/lib64"].filter((path) => existsSync(path));
  if (![bwrapPath, ...paths].every(isAbsolute))
    throw new TypeError("bwrap sandbox paths must be absolute");
  const readOnly = (path: string): string[] => ["--ro-bind", path, path];
  return ({ command, args, codeDirectory }) => {
    if (!isAbsolute(command)) throw new TypeError("The sandboxed Node path must be absolute");
    return {
      command: bwrapPath,
      args: [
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
        "--",
        command,
        ...args,
      ],
    };
  };
}
