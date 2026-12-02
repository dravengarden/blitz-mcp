"""Fetch and verify the fixed official release archive before extracting one binary."""

import hashlib
import json
from pathlib import Path
import platform
import subprocess
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent


def main():
    if (platform.system(), platform.machine()) != ("Linux", "x86_64"):
        raise SystemExit("GH-01 currently pins a Linux x86-64 upstream build")
    lock = json.loads((HERE / "upstream.json").read_text())
    with tempfile.TemporaryDirectory(dir=HERE) as temporary:
        root = Path(temporary)
        archive = root / "archive.tar.gz"
        base = "https://github.com/github/github-mcp-server/releases/download"
        subprocess.run(["curl", "--fail", "--silent", "--show-error", "--location",
                        f"{base}/v{lock['version']}/{lock['asset']}", "-o", str(archive)], check=True)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != lock["sha256"]:
            raise ValueError("official release archive checksum mismatch")
        binary = root / "github-mcp-server"
        with tarfile.open(archive) as package:
            member = package.getmember(binary.name)
            if not member.isfile():
                raise ValueError("unexpected release archive member")
            binary.write_bytes(package.extractfile(member).read())
        if hashlib.sha256(binary.read_bytes()).hexdigest() != lock["binary_sha256"]:
            raise ValueError("official release binary checksum mismatch")
        binary.chmod(0o755)
        version = subprocess.check_output([str(binary), "--version"], text=True)
        if f"Version: {lock['version']}\nCommit: {lock['commit']}\n" not in version:
            raise ValueError("official release version mismatch")
        dest = HERE / ".upstream"
        dest.mkdir(exist_ok=True)
        binary.replace(dest / binary.name)
    print("Pinned GitHub MCP Server is ready")


if __name__ == "__main__":
    main()
