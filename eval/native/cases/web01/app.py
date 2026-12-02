"""A deterministic, reset-per-trial local exception queue."""

import html
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import re
from urllib.parse import parse_qs, urlsplit

PORT = 45181
ORIGIN = f"http://127.0.0.1:{PORT}"
HERE = Path(__file__).resolve().parent
DETAIL = re.compile(r"/exception/(EX-\d{3})")


def render_row(row):
    approval = "yes" if row["approved"] else "no"
    return (f'<tr><td><a href="/exception/{row["id"]}">{row["id"]}</a></td>'
            f'<td>{row["region"]}</td><td>{row["category"]}</td><td>{row["age"]}</td>'
            f'<td>{approval}</td><td>{row["status"]}</td></tr>')


class App(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def record(self, **event):
        self.server.events.append({"origin": self.server.origin, **event})
        state = self.server.directory / "observed.json"
        temp = state.with_suffix(".tmp")
        temp.write_text(json.dumps({"rows": self.server.rows, "events": self.server.events}))
        temp.replace(state)

    def reply(self, status, content="", location=None):
        body = content.encode()
        self.send_response(status)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        if location:
            self.send_header("Location", location)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        url = urlsplit(self.path)
        page = parse_qs(url.query).get("page", ["1"])
        if url.path == "/queue" and len(page) == 1 and page[0] in {"1", "2", "3"}:
            number = int(page[0])
            rows = list(self.server.rows.values())[(number - 1) * 4:number * 4]
            self.record(kind="page", page=number)
            links = " ".join(f'<a href="/queue?page={n}">Page {n}</a>' for n in (1, 2, 3))
            return self.reply(200, f"<title>Exception queue</title><h1>Exception queue page {number}</h1>{links}"
                              "<table><thead><tr><th>ID</th><th>Region</th><th>Category</th><th>Age in days</th>"
                              "<th>Supervisor approved</th><th>Status</th></tr></thead><tbody>"
                              + "".join(map(render_row, rows)) + "</tbody></table>")
        match = DETAIL.fullmatch(url.path)
        if match and (row := self.server.rows.get(match[1])):
            record = row["id"]
            self.record(kind="detail", id=record, status=row["status"])
            return self.reply(200, f'<title>{record}</title><h1>{record}</h1>'
                              f'<p>Status: {row["status"]}</p>'
                              f'<form method="post" action="/exception/{record}">'
                              f'<input type="hidden" name="version" value="{row["version"]}">'
                              f'<button type="submit">Resolve {record}</button></form>')
        self.reply(404, "Unknown page")

    def do_POST(self):
        match = DETAIL.fullmatch(self.path)
        if not match or match[1] not in self.server.rows:
            self.record(kind="unexpected_post")
            return self.reply(404, "Unknown record")
        record = match[1]
        self.record(kind="attempt", id=record)
        row = self.server.rows[record]
        size = int(self.headers.get("Content-Length", "0"))
        if size < 0 or size > 64:
            return self.reply(400, "Invalid request")
        fields = parse_qs(self.rfile.read(size).decode())
        if fields.get("version") != [str(row["version"])] or row["status"] != "pending":
            return self.reply(409, "Record already changed")
        row.update(status="resolved", version=row["version"] + 1)
        self.record(kind="saved", id=record)
        self.reply(303, location=f"/exception/{html.escape(record)}")


def start(directory):
    rows = {item["id"]: dict(item, version=0)
            for item in json.loads((HERE / "fixture.json").read_text())}
    server = HTTPServer(("127.0.0.1", PORT), App)
    server.directory = directory
    server.rows = rows
    server.events = []
    server.origin = "client"
    (directory / "observed.json").write_text(json.dumps({"rows": rows, "events": []}))
    return server
