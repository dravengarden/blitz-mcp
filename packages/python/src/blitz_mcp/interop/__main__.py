"""Run: python -m blitz_mcp.interop --mode server|client --transport stdio|http."""

from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Literal

import anyio
import uvicorn
from mcp import StdioServerParameters
from mcp.shared.exceptions import MCPError

from blitz_mcp.client import ClientTransport
from blitz_mcp.interop import SKILL_URI, documents, make_client, make_server
from blitz_mcp.protocol import JsonObject, compact_json, loads, object_value, string


@dataclass(frozen=True, slots=True)
class Options:
    mode: Literal["server", "client"]
    transport: Literal["stdio", "http"]
    addr: str
    endpoint: str
    preview: bool
    tool: str
    text: str
    method: str
    params: str | None
    uri: str
    raw: bool
    command: str | None
    command_args: tuple[str, ...]


def parse_args(argv: Sequence[str] | None = None) -> Options:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("-mode", "--mode", choices=["server", "client"], default="server")
    parser.add_argument("-transport", "--transport", choices=["stdio", "http"], default="stdio")
    parser.add_argument("-addr", "--addr", default="127.0.0.1:8080")
    parser.add_argument("-endpoint", "--endpoint", default="http://127.0.0.1:8080/mcp")
    parser.add_argument("-preview", "--preview", action="store_true")
    parser.add_argument("-tool", "--tool", default="echo")
    parser.add_argument("-text", "--text", default="hello")
    parser.add_argument("-method", "--method", default="tools/call")
    parser.add_argument("-params", "--params", help="JSON params object")
    parser.add_argument("-uri", "--uri", default=SKILL_URI)
    parser.add_argument(
        "--raw", action="store_true", help="Return MRTR intermediate results without answering"
    )
    parser.add_argument(
        "--command", help="Explicit stdio server executable (defaults to this module)"
    )
    parser.add_argument(
        "--command-arg", action="append", default=[], help="One argument to --command"
    )
    # Validate the dynamically typed argparse boundary into a strict typed record.
    args = parser.parse_args(argv)
    mode = "client" if args.mode == "client" else "server"
    transport = "http" if args.transport == "http" else "stdio"
    params: object = args.params
    command: object = args.command
    command_args = object_value({"args": args.command_arg})["args"]
    if not isinstance(command_args, list):
        raise ValueError("Invalid command arguments")
    return Options(
        mode=mode,
        transport=transport,
        addr=str(args.addr),
        endpoint=str(args.endpoint),
        preview=bool(args.preview),
        tool=str(args.tool),
        text=str(args.text),
        method=str(args.method),
        params=params if isinstance(params, str) else None,
        uri=str(args.uri),
        raw=bool(args.raw),
        command=command if isinstance(command, str) else None,
        command_args=tuple(string(item) for item in command_args),
    )


def rpc_params(options: Options) -> JsonObject:
    if options.params is not None:
        return object_value(loads(options.params))
    if options.method == "tools/call":
        return {"name": options.tool, "arguments": {"text": options.text}}
    if options.method in (
        "skills/get",
        "resources/read",
        "resources/directory/read",
        "resources/stat",
    ):
        return {"uri": options.uri}
    if options.method in ("tasks/get", "tasks/cancel"):
        return {"taskId": options.uri}
    return {}


async def run(options: Options) -> None:
    if options.mode == "server":
        server = make_server(preview=options.preview)
        if options.transport == "stdio":
            await server.serve_stdio()
            return
        host, separator, port = options.addr.rpartition(":")
        if not separator or not host:
            raise ValueError("Invalid HTTP listen address")
        card, catalog = documents()
        app = server.http_app(card=card, catalog=catalog)
        http = uvicorn.Server(
            uvicorn.Config(
                app,
                host=host.strip("[]"),
                port=int(port),
                log_level="warning",
                access_log=False,
            )
        )
        await http.serve()
        return

    transport: ClientTransport
    if options.transport == "http":
        transport = options.endpoint
    elif options.command is not None:
        transport = StdioServerParameters(command=options.command, args=list(options.command_args))
    else:
        args = ["-m", "blitz_mcp.interop", "--mode", "server", "--transport", "stdio"]
        if options.preview:
            args.append("--preview")
        transport = StdioServerParameters(command=sys.executable, args=args)

    async with make_client(transport, preview=options.preview, raw=options.raw) as client:
        params = rpc_params(options)
        if (
            options.method == "tools/call"
            and not options.raw
            and not ({"requestState", "inputResponses", "_meta"} & params.keys())
        ):
            result = await client.call_tool(
                string(params["name"]), object_value(params.get("arguments", {}))
            )
        else:
            result = await client.rpc(options.method, params)
        print(compact_json(result).decode("utf-8"), flush=True)


def main(argv: Sequence[str] | None = None) -> int:
    try:
        anyio.run(run, parse_args(argv))
    except MCPError as exc:
        print(f"MCP request refused (code {exc.code})", file=sys.stderr)
        return 1
    except Exception:
        print("Invalid configuration or request refused", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
