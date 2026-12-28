"""GitHub release gates. Never replace an existing asset, even in a draft."""
from __future__ import annotations

import hashlib
import json
import re
import subprocess
import time
import urllib.request
from pathlib import Path

if __package__:
    from . import release_assets as assets
else:
    import release_assets as assets

require = assets.require


def api(repo, path):
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{repo}/{path}"]))


def version_tag(tag):
    require(re.fullmatch(r"v\d+\.\d+\.\d+(?:-[\w.-]+)?", tag), "Invalid release tag")
    return tag[1:].split("-")[0]


def source(repo, tag, head=None):
    version_tag(tag)
    sha = api(repo, f"commits/refs/tags/{tag}")["sha"]
    require(not head or sha == head, f"{tag} does not identify this exact commit")
    return sha


def check_ci(repo, sha, wait=0):
    deadline = time.monotonic() + wait
    while True:
        runs = api(repo, f"actions/workflows/ci.yml/runs?event=push&head_sha={sha}")["workflow_runs"]
        main = [r for r in runs if r["head_sha"] == sha and r["head_branch"] == "main"]
        if main and main[0]["conclusion"] == "success":
            break
        require(time.monotonic() < deadline and (not main or not main[0]["conclusion"]),
                f"Missing, pending or unsuccessful main CI for {sha}")
        time.sleep(10)
    require(api(repo, "commits/refs/heads/main")["sha"] == sha, "Tag must identify the current main commit")


def metadata(repo, tag):
    result = subprocess.run(["gh", "release", "view", tag, "--repo", repo, "--json",
                             "assets,tagName,isDraft,isPrerelease,publishedAt"],
                            text=True, capture_output=True)
    if result.returncode and result.stderr.strip().lower() == "release not found":
        return None
    require(result.returncode == 0, result.stderr)
    release = json.loads(result.stdout)
    require(release["tagName"] == tag, "Wrong release tag")
    return release


def digests(release):
    pins = {}
    for item in release["assets"]:
        name = item["name"]
        digest = item.get("digest") or ""
        require(name in assets.ASSETS | {assets.SUMS} and name not in pins
                and re.fullmatch(r"sha256:[0-9a-f]{64}", digest), f"Unexpected or invalid asset {name}")
        pins[name] = digest[7:]
    return pins


def download(repo, tag, name, digest):
    url = f"https://github.com/{repo}/releases/download/{tag}/{name}"
    with urllib.request.urlopen(url, timeout=90) as response:
        data = response.read()
    require(hashlib.sha256(data).hexdigest() == digest, f"Public digest mismatch for {name}")
    return data


def public(repo, tag, head=None, destination=None):
    sha = source(repo, tag, head)
    release = metadata(repo, tag)
    require(release and not release["isDraft"] and release["publishedAt"]
            and not release["isPrerelease"], "A public stable GitHub release is required")
    remote = digests(release)
    require(remote.keys() == assets.ASSETS | {assets.SUMS}, "Incomplete public inventory")
    data = download(repo, tag, assets.SUMS, remote.pop(assets.SUMS))
    pins = assets.checksums(data)
    require(pins == remote, "Public manifest differs from GitHub digests")
    if destination:
        destination.mkdir(parents=True, exist_ok=True)
        for name, digest in pins.items():
            target = destination / name
            if target.is_file() and assets.sha256_file(target) == digest:
                continue
            payload = download(repo, tag, name, digest)
            write_file(target, payload)
        write_file(destination / assets.SUMS, data)
        assets.verify(destination, version_tag(tag))
    return sha, pins


def write_file(path: Path, data: bytes):
    import tempfile
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        f.write(data)
    Path(f.name).replace(path)


def compare(release, local):
    existing = digests(release)
    require(all(local.get(n) == digest for n, digest in existing.items()),
            "Refusing to replace an existing release asset")
    missing = sorted(local.keys() - existing.keys())
    require(release["isDraft"] or not missing, "Published release incomplete, refusing modification")
    return missing


def publish(repo, tag, head, directory, local, finalize, prerelease=False, wait=0):
    source(repo, tag, head)
    current = metadata(repo, tag)
    if current:
        compare(current, local)
        if not current["isDraft"]:
            print("Published release already matches. No changes.")
            return
    check_ci(repo, head, wait)
    if not current:
        subprocess.run(["gh", "release", "create", tag, "--repo", repo, "--verify-tag",
                        "--draft", "--generate-notes", "--title", f"Suzu {tag}"]
                       + (["--prerelease"] if prerelease else []), check=True)
    draft = metadata(repo, tag)
    require(draft and draft["isDraft"] and draft["isPrerelease"] == prerelease,
            "Release state changed or wrong draft type")
    missing = compare(draft, local)
    if missing:
        subprocess.run(["gh", "release", "upload", tag, "--repo", repo,
                        *(str(directory / name) for name in missing)], check=True)
    final = metadata(repo, tag)
    require(final and final["isDraft"] and not compare(final, local), "Incomplete or modified draft")
    if finalize:
        source(repo, tag, head)
        check_ci(repo, head)
        subprocess.run(["gh", "release", "edit", tag, "--repo", repo, "--draft=false"], check=True)
        live = metadata(repo, tag)
        require(live and not live["isDraft"] and digests(live) == local, "Publication verification failed")
