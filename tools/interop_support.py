"""Local process and stateless HTTP helpers shared by the interop/CI runners."""

from __future__ import annotations

import contextlib
import http.client
import json
import os
import shutil
import signal
import socket
import subprocess
import time
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

from check_conformance import reject_constant, unique_object

ROOT = Path(__file__).resolve().parents[1]
LANGUAGES = ("ts", "rust", "go", "python")
VERSION = "2026-07-28"
NS = "io.modelcontextprotocol/"
LIVE_PREVIEW = frozenset({"go", "python"})
LOOPBACK = "127.0.0.1"
MAX_RESPONSE_BYTES = 4 << 20
BUILD_TIMEOUT = 900


class RunFailure(RuntimeError):
    """A bounded diagnostic; never embed subprocess stdout/stderr or wire data."""


def json_object(raw: bytes) -> dict[str, Any]:
    try:
        decoded = json.loads(
            raw, object_pairs_hook=unique_object, parse_constant=reject_constant
        )
    except (ValueError, RecursionError):
        raise RunFailure("invalid_json") from None
    if not isinstance(decoded, dict):
        raise RunFailure("expected_object")
    return decoded


def environment() -> dict[str, str]:
    env = os.environ.copy()
    env.update(
        GOTOOLCHAIN="local",
        UV_PYTHON_DOWNLOADS="never",
        # All servers are locally spawned fixtures. Avoid inherited HTTP proxies.
        NO_PROXY=LOOPBACK,
        no_proxy=LOOPBACK,
        GIT_TERMINAL_PROMPT="0",
    )
    return env


def stop_process(process: subprocess.Popen[bytes]) -> None:
    """Reap the process, also stopping descendants (e.g. stdio server children)."""
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGTERM)
    try:
        process.wait(timeout=3)
    except subprocess.TimeoutExpired:
        pass
    # Descendants can outlive the group leader.
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGKILL)
    process.wait(timeout=3)


def invoke(
    argv: list[str] | tuple[str, ...],
    *,
    cwd: Path = ROOT,
    timeout: float = 30,
    quiet: bool = False,
) -> bytes:
    """Execute without a shell and bound the time, including child cleanup."""
    try:
        process = subprocess.Popen(
            argv,
            cwd=cwd,
            env=environment(),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL if quiet else subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
    except OSError:
        raise RunFailure("spawn_failed") from None
    try:
        try:
            stdout, _ = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            raise RunFailure("timeout") from None
        if process.returncode:
            raise RunFailure("exit_nonzero")
        return stdout or b""
    finally:
        stop_process(process)


@dataclass(frozen=True)
class CLI:
    language: str
    argv: tuple[str, ...]

    def server_argv(
        self, *, port: int | None = None, preview: bool = False
    ) -> list[str]:
        if preview and self.language not in LIVE_PREVIEW:
            raise ValueError("CLI does not serve the experimental profile")
        args = [
            "-mode=server",
            "-transport=stdio" if port is None else "-transport=http",
        ]
        if port is not None:
            args.append(f"-addr={LOOPBACK}:{port}")
        if preview:
            args.append("-preview")
        return [*self.argv, *args]

    def http_argv(
        self,
        endpoint: str,
        method: str,
        *,
        uri: str | None = None,
        params: dict[str, Any] | None = None,
        preview: bool = False,
    ) -> list[str]:
        if preview and self.language not in LIVE_PREVIEW:
            raise ValueError("CLI does not implement the experimental client")
        args = [
            "-mode=client",
            "-transport=http",
            f"-endpoint={endpoint}",
            f"-method={method}",
        ]
        if uri is not None:
            args.append(f"-uri={uri}")
        if params is not None:
            args.append(
                "-params="
                + json.dumps(params, separators=(",", ":"), ensure_ascii=False)
            )
        if preview:
            args.append("-preview")
        return [*self.argv, *args]

    def stdio_probe_argv(self, server: CLI) -> list[str] | None:
        target = server.server_argv()
        if self.language in ("ts", "rust"):
            # These CLIs expose an arbitrary-child aggregate smoke subcommand.
            return [*self.argv, "client", "--stdio", *target]
        if self.language == "go" and server.language != "go":
            # Go's stdio client only spawns its own executable.
            return None
        args = [
            *self.argv,
            "-mode=client",
            "-transport=stdio",
            "-method=tools/call",
            '-params={"name":"echo","arguments":{"text":"Sample interop message."}}',
        ]
        if self.language == "python":
            args.extend(["--command", target[0]])
            args.extend("--command-arg=" + arg for arg in target[1:])
        return args


def prepare_cli(language: str, scratch: Path) -> CLI:
    """Build from the repository's exact lockfiles, never download a toolchain."""

    def build(argv: list[str], cwd: Path = ROOT, *, quiet: bool = True) -> bytes:
        return invoke(argv, cwd=cwd, timeout=BUILD_TIMEOUT, quiet=quiet)

    if language == "ts":
        directory = ROOT / "packages/ts"
        build(["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"], directory)
        build(["npm", "run", "build"], directory)
        node = shutil.which("node")
        if node is None:
            raise RunFailure("spawn_failed")
        return CLI(language, (node, str(directory / "bin/interop")))
    if language == "rust":
        output = build(
            [
                "cargo",
                "build",
                "--locked",
                "-p",
                "blitz-mcp",
                "--example",
                "blitz-interop",
                "--message-format=json",
            ],
            quiet=False,
        )
        for line in reversed(output.splitlines()):
            event = json_object(line)
            if (
                event.get("reason") == "compiler-artifact"
                and event.get("target", {}).get("name") == "blitz-interop"
                and "example" in event["target"]["kind"]
                and event.get("executable")
            ):
                return CLI(language, (event["executable"],))
        raise RunFailure("missing_artifact")
    if language == "go":
        binary = scratch / "blitz-interop-go"
        build(
            ["go", "build", "-mod=readonly", "-o", str(binary), "./cmd/blitz-interop"],
            ROOT / "sdk/go",
        )
        return CLI(language, (str(binary),))
    if language == "python":
        directory = ROOT / "packages/python"
        build(["uv", "sync", "--locked", "--no-dev"], directory)
        executable = (
            build(
                [
                    "uv",
                    "run",
                    "--locked",
                    "--no-sync",
                    "python",
                    "-c",
                    "import sys; print(sys.executable)",
                ],
                directory,
                quiet=False,
            )
            .decode("utf-8")
            .strip()
        )
        if not Path(executable).is_file():
            raise RunFailure("missing_artifact")
        return CLI(language, (executable, "-m", "blitz_mcp.interop"))
    raise ValueError("unknown language")


def loopback_port(endpoint: str) -> int:
    parsed = urlsplit(endpoint)
    if (
        parsed.scheme != "http"
        or parsed.hostname != LOOPBACK
        or parsed.username is not None
        or parsed.password is not None
        or parsed.path != "/mcp"
        or parsed.query
        or parsed.fragment
        or parsed.port is None
        or parsed.port == 0
    ):
        raise ValueError("expected a loopback MCP endpoint")
    return parsed.port


def _read_reply(
    response: http.client.HTTPResponse, request_id: int | None
) -> dict[str, Any]:
    if response.getheader("Content-Type", "").split(";")[0] == "text/event-stream":
        # A preview server may use SSE even for a single finite RPC response.
        size = 0
        parts: list[bytes] = []
        while size < MAX_RESPONSE_BYTES:
            line = response.readline(MAX_RESPONSE_BYTES - size + 1)
            if not line:
                break
            size += len(line)
            if size > MAX_RESPONSE_BYTES:
                break
            if line.startswith(b"data:"):
                parts.append(line[5:].lstrip(b" ").rstrip(b"\r\n"))
            if not line.strip() and parts:
                message = json_object(b"\n".join(parts))
                parts.clear()
                if message.get("id") == request_id and (
                    "result" in message or "error" in message
                ):
                    return message
        raise RunFailure("missing_sse_response")
    raw = response.read(MAX_RESPONSE_BYTES + 1)
    if len(raw) > MAX_RESPONSE_BYTES:
        raise RunFailure("response_too_large")
    return json_object(raw)


def http_exchange(
    endpoint: str,
    *,
    method: str | None = None,
    params: dict[str, Any] | None = None,
    capabilities: dict[str, Any] | None = None,
    path: str = "/mcp",
    timeout: float = 5,
) -> tuple[int, dict[str, Any]]:
    """Direct local HTTP diagnostic, no redirects, authentication, sessions or proxy."""
    connection = http.client.HTTPConnection(
        LOOPBACK, loopback_port(endpoint), timeout=timeout
    )
    try:
        if method is None:
            connection.request(
                "GET",
                path,
                headers={
                    "Accept": "application/json, application/mcp-server-card+json"
                },
            )
        else:
            args = {
                **(params or {}),
                "_meta": {
                    NS + "protocolVersion": VERSION,
                    NS + "clientCapabilities": capabilities or {},
                },
            }
            headers = {
                "Content-Type": "application/json",
                "Accept": "application/json, text/event-stream",
                "Mcp-Protocol-Version": VERSION,
                "Mcp-Method": method,
            }
            field = {
                "tools/call": "name",
                "resources/read": "uri",
                "skills/get": "uri",
                "resources/directory/read": "uri",
                "tasks/get": "taskId",
                "tasks/cancel": "taskId",
            }.get(method)
            if field is not None:
                headers["Mcp-Name"] = args[field]
            message = {"jsonrpc": "2.0", "id": 1, "method": method, "params": args}
            connection.request(
                "POST", "/mcp", json.dumps(message).encode(), headers=headers
            )
        response = connection.getresponse()
        if response.getheader("Mcp-Session-Id") is not None:
            raise RunFailure("unexpected_session")
        if response.status != 200:
            return response.status, {}
        result = _read_reply(response, 1 if method else None)
        return response.status, result
    finally:
        connection.close()


def rpc(
    endpoint: str, method: str, params: dict[str, Any] | None = None, **kwargs: Any
) -> dict[str, Any]:
    status, message = http_exchange(endpoint, method=method, params=params, **kwargs)
    if (
        status != 200
        or message.get("jsonrpc") != "2.0"
        or message.get("id") != 1
        or not isinstance(message.get("result"), dict)
        or "error" in message
    ):
        raise RunFailure("rpc_refused")
    return message["result"]


@contextlib.contextmanager
def http_server(
    cli: CLI, *, preview: bool = False, timeout: float = 30
) -> Iterator[str]:
    """Start a real CLI server on a free loopback port; require stateless discovery."""
    # Go and Python do not print an ephemeral bound address, so all CLIs use
    # an OS-assigned port reserved immediately before spawn. Readiness probes
    # check both the child process and a valid stateless response.
    with socket.socket() as reservation:
        reservation.bind((LOOPBACK, 0))
        port = reservation.getsockname()[1]
    endpoint = f"http://{LOOPBACK}:{port}/mcp"
    try:
        process = subprocess.Popen(
            cli.server_argv(port=port, preview=preview),
            cwd=ROOT,
            env=environment(),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
    except OSError:
        raise RunFailure("spawn_failed") from None
    try:
        deadline = time.monotonic() + timeout
        while True:
            if process.poll() is not None:
                raise RunFailure("server_exited")
            try:
                result = rpc(endpoint, "server/discover", timeout=1)
            except (OSError, http.client.HTTPException, RunFailure):
                if time.monotonic() >= deadline:
                    raise RunFailure("server_not_ready") from None
                time.sleep(0.05)
                continue
            if (
                result.get("supportedVersions") != [VERSION]
                or result.get("resultType") != "complete"
            ):
                raise RunFailure("unsupported_protocol")
            if process.poll() is not None:
                raise RunFailure("server_exited")
            break
        yield endpoint
    finally:
        stop_process(process)
