#!/usr/bin/env python3
"""Publish existing CI artifacts. This script never builds or executes binaries."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys


def manifest_version(text):
    package = text.split("[package]", 1)[1].split("\n[", 1)[0]
    match = re.search(r'^version\s*=\s*"([^"]+)"', package, re.MULTILINE)
    if not match:
        raise RuntimeError("Cargo.toml has no package version")
    return match[1]


def package_version():
    version = manifest_version(Path("Cargo.toml").read_text())
    for block in Path("Cargo.lock").read_text().split("[[package]]")[1:]:
        if re.search(r'^name = "appvault"$', block, re.MULTILINE):
            locked = re.search(r'^version = "([^"]+)"$', block, re.MULTILINE)
            if not locked or locked[1] != version:
                raise RuntimeError("Keep the appvault versions in Cargo.toml and Cargo.lock in sync")
            return version
    raise RuntimeError("Cargo.lock has no appvault package")


def gh_json(endpoint):
    result = subprocess.run(["gh", "api", endpoint], capture_output=True, text=True)
    if result.returncode == 0:
        return json.loads(result.stdout)
    if "HTTP 404" in result.stderr:
        return None
    raise RuntimeError(result.stderr.strip() or "GitHub API request failed")


def tag_commit(repo, tag):
    reference = gh_json(f"repos/{repo}/git/ref/tags/{tag}")
    target = reference["object"] if reference else None
    for _ in range(8):
        if not target or target["type"] == "commit":
            break
        if target["type"] != "tag":
            raise RuntimeError(f"{tag} does not point to a commit")
        target = gh_json(f"repos/{repo}/git/tags/{target['sha']}")["object"]
    if target and target["type"] != "commit":
        raise RuntimeError(f"{tag} does not resolve to a commit")
    return target["sha"] if target else None


def release_state(repo, tag, commit):
    target = tag_commit(repo, tag)
    if target and target != commit:
        raise RuntimeError(
            f"{tag} already points to another commit. Bump the package version in "
            "Cargo.toml and Cargo.lock before publishing new changes; existing tags are never moved."
        )
    release = gh_json(f"repos/{repo}/releases/tags/{tag}")
    if release is None:
        # Include an interrupted draft whose tag may not have been created yet.
        release = next((r for r in gh_json(f"repos/{repo}/releases?per_page=100") or []
                        if r["tag_name"] == tag), None)
    if release and not target and release["target_commitish"] != commit:
        raise RuntimeError(f"The existing draft for {tag} belongs to another commit")
    return release


def prepare_run(repo, run_id):
    if not run_id.isdecimal():
        raise RuntimeError("The artifact run ID must contain only digits")
    run = gh_json(f"repos/{repo}/actions/runs/{run_id}")
    if not run or run["status"] != "completed" or run["conclusion"] != "success":
        raise RuntimeError("Only a completed successful build can be published")
    if run["head_repository"]["full_name"] != repo or run["event"] not in ("push", "workflow_dispatch"):
        raise RuntimeError("Only builds from this repository can be published, not pull-request or fork artifacts")
    artifacts = gh_json(f"repos/{repo}/actions/runs/{run_id}/artifacts")
    if not any(a["name"] == "AppVault-linux-x86_64" and not a["expired"] for a in artifacts["artifacts"]):
        raise RuntimeError("The successful run has no unexpired AppVault release artifact")
    commit = run["head_sha"]
    manifest = gh_json(f"repos/{repo}/contents/Cargo.toml?ref={commit}")
    version = manifest_version(base64.b64decode(manifest["content"]).decode("utf-8"))
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[\w.-]+)?(?:\+[\w.-]+)?", version):
        raise RuntimeError("The built commit has an invalid package version")
    if not re.fullmatch(r"[0-9a-fA-F]{40}", commit):
        raise RuntimeError("The build has an invalid source commit")
    release_state(repo, f"v{version}", commit)
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
        output.write(f"version={version}\ncommit={commit}\nrun_id={run_id}\n")
    print(f"Publishing the existing successful build {run_id}, version {version}, source {commit}")


def verify_assets(directory, version):
    names = {f"AppVault-{version}-x86_64.AppImage", f"appvault-{version}-linux-x86_64"}
    checksums = {}
    for line in (directory / "SHA256SUMS").read_text().splitlines():
        digest, name = line.split(maxsplit=1)
        name = name.lstrip("*")
        if name not in names or name in checksums or not re.fullmatch(r"[0-9a-fA-F]{64}", digest):
            raise RuntimeError("SHA256SUMS must list exactly the two expected release binaries")
        checksums[name] = digest.lower()
    if checksums.keys() != names:
        raise RuntimeError("SHA256SUMS is missing a release binary")
    for name, expected in checksums.items():
        with (directory / name).open("rb") as file:
            header = file.read(11)
            if not header.startswith(b"\x7fELF") or (name.endswith(".AppImage") and header[8:11] != b"AI\x02"):
                raise RuntimeError(f"Invalid release binary: {name}")
            file.seek(0)
            digest = hashlib.sha256()
            for chunk in iter(lambda: file.read(1024 * 1024), b""):
                digest.update(chunk)
        if digest.hexdigest() != expected:
            raise RuntimeError(f"Checksum mismatch: {name}")
    return [str(directory / name) for name in sorted(names)] + [str(directory / "SHA256SUMS")]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--print-version", action="store_true")
    parser.add_argument("--prepare-run")
    parser.add_argument("--repo")
    parser.add_argument("--version")
    parser.add_argument("--commit")
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--artifacts", type=Path, default=Path("dist"))
    args = parser.parse_args()
    if args.print_version:
        print(package_version())
        return
    if not args.repo or not re.fullmatch(r"[\w.-]+/[\w.-]+", args.repo):
        parser.error("--repo owner/repository is required")
    if args.prepare_run:
        prepare_run(args.repo, args.prepare_run)
        return
    if not args.version or not re.fullmatch(r"\d+\.\d+\.\d+(?:-[\w.-]+)?(?:\+[\w.-]+)?", args.version):
        parser.error("--version must be a package version, such as 0.1.0")
    if not args.commit or not re.fullmatch(r"[0-9a-fA-F]{40}", args.commit):
        parser.error("--commit must be the full SHA of the successfully built source")
    tag = f"v{args.version}"
    release = release_state(args.repo, tag, args.commit)
    if args.check:
        print(f"Release {tag} is ready for commit {args.commit}")
        return
    assets = verify_assets(args.artifacts, args.version)
    base = ["gh", "release"]
    prerelease = "-" in args.version.split("+", 1)[0]
    if release:
        if release.get("immutable") and not release["draft"]:
            print(f"Already published: {release['html_url']}")
            return
        subprocess.run(base + ["upload", tag, *assets, "--repo", args.repo, "--clobber"], check=True)
        if release["draft"]:
            subprocess.run(base + ["edit", tag, "--repo", args.repo, "--draft=false",
                                   f"--prerelease={str(prerelease).lower()}"], check=True)
    else:
        target = tag_commit(args.repo, tag)
        if target and target != args.commit:
            raise RuntimeError("Release tag changed before publication; refusing to publish")
        command = base + ["create", tag, *assets, "--repo", args.repo,
                          "--title", f"AppVault {tag}", "--generate-notes"]
        if target:
            command.append("--verify-tag")
        else:
            command.extend(["--target", args.commit])
        if prerelease:
            command.append("--prerelease")
        subprocess.run(command, check=True)
    print(f"https://github.com/{args.repo}/releases/tag/{tag}")


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Release publishing failed: {error}")
