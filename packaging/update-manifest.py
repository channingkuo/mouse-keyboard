"""Build the manifest for the final installer bytes in dist."""
import hashlib
import json
import re
import sys
from pathlib import Path

version, directory = sys.argv[1:]
if not re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", version):
    raise SystemExit("Expected a stable release version")
tag = f"v{version}"
assets = []
for platform, arch, suffix in (
    ("macos", "arm64", "dmg"),
    ("macos", "x86_64", "dmg"),
    ("windows", "x86_64", "setup.exe"),
):
    separator = "-" if platform == "windows" else "."
    name = f"mouse-keyboard-{tag}-{platform}-{arch}{separator}{suffix}"
    path = Path(directory) / name
    size = path.stat().st_size
    if not 0 < size <= 256 * 1024 * 1024:
        raise SystemExit(f"Unexpected installer size: {name}")
    with path.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    assets.append(dict(platform=platform, arch=arch, name=name, size=size, sha256=digest))
Path(directory, "update-manifest.json").write_bytes(
    (json.dumps(dict(format=1, tag=tag, assets=assets), indent=2) + "\n").encode("utf-8")
)
