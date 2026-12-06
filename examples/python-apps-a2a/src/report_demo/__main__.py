"""Run the real HTTP report server: python -m report_demo [--port 8080] [--preview]."""

from __future__ import annotations

import argparse
import socket

import anyio
import uvicorn

from .server import create_app


async def serve(port: int, *, preview: bool) -> None:
    # Bind first so the local A2A card advertises the actual port even for
    # ephemeral smoke tests. Neither route trusts an incoming Host header.
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", port))
        listener.listen(128)
        listener.setblocking(False)
        origin = f"http://127.0.0.1:{listener.getsockname()[1]}"
        async with anyio.create_task_group() as workers:
            app = create_app(origin, workers, preview=preview)
            server = uvicorn.Server(
                uvicorn.Config(
                    app,
                    log_level="warning",
                    access_log=False,
                    proxy_headers=False,
                    timeout_graceful_shutdown=5,
                )
            )
            print(origin + "/mcp", flush=True)
            try:
                await server.serve(sockets=[listener])
            finally:
                workers.cancel_scope.cancel()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8080)
    parser.add_argument("--preview", action="store_true", help="Opt into draft files/interceptors")
    args = parser.parse_args()
    port = int(args.port)
    if not 0 <= port <= 65535:
        parser.error("Port must be between 0 and 65535")
    anyio.run(serve_with_flag, port, bool(args.preview))


async def serve_with_flag(port: int, preview: bool) -> None:
    await serve(port, preview=preview)


if __name__ == "__main__":
    main()
