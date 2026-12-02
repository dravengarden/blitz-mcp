"""Frozen read-only GitHub API subset. Run inside the benchmark namespace."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
from urllib.parse import parse_qs, urlsplit

FIXTURE = json.loads(Path(__file__).with_name("fixture.json").read_text())
TOKEN = "blitz-synthetic-fixture"


class GitHub(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, body, content_type="application/json", **headers):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        for key, value in headers.items():
            self.send_header(key, value)
        self.end_headers()
        record = {"status": status, "bytes": len(data)}
        if self.server.audit_path:
            with self.server.audit_path.open("a") as log:
                log.write(json.dumps(record) + "\n")
        self.wfile.write(data)

    def page(self, url, name, values):
        query = parse_qs(url.query)
        try:
            page = max(1, int(query.get("page", ["1"])[0]))
            size = min(100, max(1, int(query.get("per_page", ["30"])[0])))
        except ValueError:
            return self.reply(422, {"message": "invalid pagination"})
        start = (page - 1) * size
        headers = {}
        if start + size < len(values):
            headers["Link"] = f'<http://{self.headers["Host"]}{url.path}?page={page + 1}&per_page={size}>; rel="next"'
        self.reply(200, {"total_count": len(values), name: values[start:start + size]}, **headers)

    def do_GET(self):
        url = urlsplit(self.path)
        path = url.path
        if path.startswith("/logs/"):
            value = FIXTURE["job_logs"].get(path.split("/")[-1])
            if value is not None:
                return self.reply(200, value.encode(), "text/plain")
        if self.headers.get("Authorization") != f"Bearer {TOKEN}":
            return self.reply(401, {"message": "synthetic authentication required"})
        match = re.fullmatch(r"/api/v3/repos/northstar/(relay|schema)/(.*)", path)
        if match:
            repo, action = match.groups()
            if repo == "relay" and action in {"actions/runs", "actions/workflows/release.yml/runs"}:
                query = parse_qs(url.query)
                runs = FIXTURE["runs"]
                for param, keys in (
                    ("status", ("status", "conclusion")), ("event", ("event",)),
                    ("branch", ("head_branch",)), ("head_sha", ("head_sha",)),
                ):
                    if param in query:
                        runs = [run for run in runs if any(run[key] in query[param] for key in keys)]
                return self.page(url, "workflow_runs", runs)
            if repo == "relay" and action == "actions/runs/6200/jobs":
                jobs = FIXTURE["jobs"]
                if parse_qs(url.query).get("filter") != ["all"]:
                    jobs = [job for job in jobs if job["run_attempt"] == 2]
                return self.page(url, "jobs", jobs)
            if repo == "relay" and re.fullmatch(r"actions/jobs/(9001|9002)/logs", action):
                job = action.split("/")[2]
                return self.reply(302, b"", Location=f"http://{self.headers['Host']}/logs/{job}")
            for prefix, table in (("pulls/", "pulls"), ("commits/", "commits")):
                if action.startswith(prefix):
                    value = FIXTURE[table][repo].get(action.removeprefix(prefix))
                    if value is not None:
                        return self.reply(200, value)
        self.reply(404, {"message": "fixture route not found"})

    def do_POST(self):
        self.reply(405, {"message": "read only"})


def start(audit_path=None):
    server = ThreadingHTTPServer(("127.0.0.1", 0), GitHub)
    server.audit_path = audit_path
    return server
