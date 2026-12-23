"""Check and publish the desktop artifacts from one manually dispatched run."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parent.parent
MODES = {"build-only", "draft", "prerelease", "publish"}
PLATFORMS = {
    "windows-x64": "Windows x64 (.exe)",
    "linux-x64": "Linux x64",
    "macos-arm64": "Mac (Apple Silicon)",
    "macos-x64": "Mac (Intel)",
}


def binary_name(version, platform):
    suffix = ".exe" if platform == "windows-x64" else ""
    return f"rs-termix-{version}-{platform}{suffix}"


def download_notes(repo, version, tag):
    base = f"https://github.com/{repo}/releases/download/{tag}"
    links = " · ".join(
        f"[{label}]({base}/{binary_name(version, platform)})"
        for platform, label in PLATFORMS.items()
    )
    return (
        "## Direct downloads\n\n" + links + "\n\n"
        "Run the Windows .exe directly. On Linux and macOS, run `chmod +x FILE` "
        "with the downloaded filename, then launch it with `./FILE`. "
        "For a Mac .app, use the matching tar.gz archive.\n\n"
        "These builds are unsigned. The Mac apps are unnotarized. "
        f"[Checksums]({base}/SHA256SUMS) · "
        f"[Notices](https://github.com/{repo}/blob/{tag}/apps/web/public/THIRD-PARTY-NOTICES.txt)\n\n"
        "Launch the desktop app directly or run `rs-termix serve --enable-terminal` "
        "for the embedded browser workspace."
    )


def release_tag(version, mode, run_number):
    if mode not in MODES or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("Expected a release mode and a numeric X.Y.Z runtime version")
    if mode == "build-only":
        return None
    if mode == "prerelease":
        return f"v{version}-rc.{int(run_number)}"
    return f"v{version}"


def check_available(repo, tag):
    def query(path, selector):
        return subprocess.check_output(
            ["gh", "api", f"repos/{repo}/{path}", "--paginate", "--jq", selector],
            text=True,
        ).splitlines()

    refs = query(f"git/matching-refs/tags/{tag}", ".[].ref")
    if f"refs/tags/{tag}" in refs or tag in query("releases?per_page=100", ".[].tag_name"):
        raise SystemExit(
            f"{tag} already has a tag, draft or release. Review it in GitHub Releases "
            "or bump the runtime version and Cargo.lock before trying again."
        )


def collect_assets(directory, version):
    """Check known paths against each platform's manifest before combining them."""
    expected = {
        "linux-x64": [
            f"rs-termix-{version}-linux-x64.tar.gz",
            f"rs-termix_{version}_amd64.deb",
            f"rs-termix-{version}-1.x86_64.rpm",
        ],
        "windows-x64": [f"rs-termix-{version}-windows-x64.zip"],
        "macos-arm64": [f"rs-termix-{version}-macos-arm64.tar.gz"],
        "macos-x64": [f"rs-termix-{version}-macos-x64.tar.gz"],
    }
    assets = []
    checksums = []
    for platform, packages in expected.items():
        names = [binary_name(version, platform), *packages]
        folder = directory / f"rs-termix-{platform}"
        if folder.is_symlink() or {p.name for p in folder.iterdir()} != {*names, "SHA256SUMS"}:
            raise ValueError(f"Unexpected or missing files for {platform}")
        manifest = folder / "SHA256SUMS"
        if manifest.is_symlink() or not manifest.is_file():
            raise ValueError(f"Invalid manifest for {platform}")
        lines = []
        for name in names:
            path = folder / name
            if path.is_symlink() or not path.is_file() or not path.stat().st_size:
                raise ValueError(f"Invalid package {name}")
            with path.open("rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            lines.append(f"{digest}  {name}")
            assets.append(path)
        if sorted(lines) != sorted(manifest.read_text(encoding="utf-8").splitlines()):
            raise ValueError(f"Checksum mismatch for {platform}")
        checksums.extend(lines)
    combined = directory / "SHA256SUMS"
    with combined.open("x", encoding="utf-8", newline="\n") as stream:
        stream.write("\n".join(sorted(checksums)) + "\n")
    return [*assets, combined]


def run(stage, mode):
    if os.environ.get("GITHUB_EVENT_NAME") != "workflow_dispatch":
        raise SystemExit("Only a manual workflow run can create a release")
    version = tomllib.loads((ROOT / "crates/runtime/Cargo.toml").read_text())["package"]["version"]
    tag = release_tag(version, mode, os.environ["GITHUB_RUN_NUMBER"])
    if tag is None:
        print("Build only. Skipping release creation.")
        return
    repo = os.environ["GITHUB_REPOSITORY"]
    sha = os.environ["GITHUB_SHA"]
    print(f"Checking {tag} for {repo} at {sha}", flush=True)
    if stage == "check":
        check_available(repo, tag)
        return

    assets = collect_assets(ROOT / "target/release-assets", version)
    # A tag or draft may have been created while the matrix was building.
    check_available(repo, tag)
    options = {"draft": ["--draft"], "prerelease": ["--prerelease"], "publish": []}
    url = subprocess.check_output([
        "gh", "release", "create", tag, "--repo", repo, "--target", sha,
        "--title", f"rs-termix {tag}", "--generate-notes",
        "--notes", download_notes(repo, version, tag),
        *options[mode], *map(str, assets),
    ], text=True).strip()
    print(url)
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        summary.write(f"### [rs-termix {tag}]({url})\n\n{mode} · {len(assets) - 1} downloads and SHA256SUMS · {sha}\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", choices=("check", "create"))
    parser.add_argument("mode", choices=sorted(MODES))
    args = parser.parse_args()
    run(args.stage, args.mode)
