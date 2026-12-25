#!/usr/bin/env python3
"""Print the private cross-linker bin directory, fetching it once per checkout."""
import hashlib
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request
from pathlib import Path

VERSION = "20261215"
NAME = f"llvm-mingw-{VERSION}-ucrt-ubuntu-22.04-x86_64"
URL = f"https://github.com/mstorsjo/llvm-mingw/releases/download/{VERSION}/{NAME}.tar.xz"
SHA256 = "7f4e94c4c3a22644d55d161c15c3c0cb4aae2373a83af87e460bb8c0af7058be"


def fetch():
    common = subprocess.check_output(
        ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
        cwd=Path(__file__).parent, text=True,
    ).strip()
    root = Path(common).parent / "local" / "llvm-mingw"
    destination = root / NAME
    if not destination.exists():
        root.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=root) as scratch:
            archive = Path(scratch) / "sdk.tar.xz"
            with urllib.request.urlopen(URL, timeout=120) as response, archive.open("wb") as out:
                shutil.copyfileobj(response, out)
            with archive.open("rb") as data:
                if hashlib.file_digest(data, "sha256").hexdigest() != SHA256:
                    raise SystemExit("llvm-mingw SHA-256 mismatch")
            with tarfile.open(archive) as sdk:
                sdk.extractall(scratch, filter="data")
            (Path(scratch) / NAME).rename(destination)
    return destination / "bin"


if __name__ == "__main__":
    print(fetch())
