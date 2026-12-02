"""Run exactly one GitHub MCP surface in an isolated loopback namespace."""

import errno
import os
from pathlib import Path
import socket
import subprocess
import sys
from threading import Thread

from mock import TOKEN, start


def main():
    upstream, root = sys.argv[1:]
    with socket.socket() as probe:
        probe.settimeout(1)
        try:
            probe.connect(("192.0.2.1", 443))
        except OSError as exc:
            if exc.errno != errno.ENETUNREACH:
                raise
        else:
            raise RuntimeError("expected isolated network")
    server = start(Path(root) / "backend.jsonl")
    Thread(target=server.serve_forever, daemon=True).start()
    stock = [
        upstream, "stdio", "--gh-host", f"http://127.0.0.1:{server.server_port}",
        "--read-only", "--tools", "actions_list,get_job_logs,pull_request_read,get_commit",
    ]
    env = {key: value for key in ("PATH", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")
           if (value := os.environ.get(key))}
    env["GITHUB_PERSONAL_ACCESS_TOKEN"] = TOKEN
    try:
        return subprocess.run(stock, env=env).returncode
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    raise SystemExit(main())
