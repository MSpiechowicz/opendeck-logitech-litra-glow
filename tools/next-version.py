#!/usr/bin/env python3
"""Print the version the next release should get.

- The manifest version has no tag yet (first release, or a manual bump in
  manifest.json) -> release the manifest version as it is.
- Otherwise bump the latest v* tag from the commit messages since it
  (Conventional Commits): "type!:" or "BREAKING CHANGE" -> major,
  "feat" -> minor, anything else -> patch.
"""
import glob, json, re, subprocess, sys

def git(*args):
    return subprocess.run(["git", *args], capture_output=True, text=True, check=True).stdout

manifest = glob.glob("*.sdPlugin/manifest.json")[0]
current = json.load(open(manifest))["Version"]
tags = [t for t in git("tag", "--list", "v*").split() if re.fullmatch(r"v\d+\.\d+\.\d+", t)]
if f"v{current}" not in tags:
    print(current)
    sys.exit(0)

latest = max(tags, key=lambda t: tuple(map(int, t[1:].split("."))))
major, minor, patch = map(int, latest[1:].split("."))
log = git("log", f"{latest}..HEAD", "--format=%s%n%b%x00")
messages = [m.strip() for m in log.split("\0") if m.strip()]
if any(re.match(r"^\w+(\([^)]*\))?!:", m) or "BREAKING CHANGE" in m for m in messages):
    major, minor, patch = major + 1, 0, 0
elif any(re.match(r"^feat(\([^)]*\))?:", m) for m in messages):
    minor, patch = minor + 1, 0
else:
    patch += 1
print(f"{major}.{minor}.{patch}")
