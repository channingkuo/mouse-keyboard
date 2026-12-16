"""Check workspace version increases along the release branch's first-parent history."""
import os
import re
import subprocess
import tomllib
from pathlib import Path


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def version(contents):
    raw = tomllib.loads(contents)["workspace"]["package"]["version"]
    if not re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", raw):
        raise SystemExit("workspace version must be MAJOR.MINOR.PATCH")
    return tuple(map(int, raw.split(".")))


def at(commit):
    return version(git("show", f"{commit}:Cargo.toml"))


if __name__ == "__main__":
    current = version(Path("Cargo.toml").read_text(encoding="utf-8"))
    before = os.environ.get("PUSH_BEFORE")
    if before and any(char != "0" for char in before):
        for commit in git("rev-list", "--first-parent", "--reverse", f"{before}..HEAD").splitlines():
            if at(commit) <= at(f"{commit}^1"):
                raise SystemExit(f"{commit[:12]} must increase [workspace.package].version in Cargo.toml")
    print("version=" + ".".join(map(str, current)))
