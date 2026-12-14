import argparse
import json
import os
import re
import subprocess

PACKAGE_RE = re.compile(
    r"^pr-desk-rs-(?:windows-x86_64|linux-x86_64|macos-arm64)"
    r"(?:-[0-9a-f]{40}(?:-[0-9]+-[0-9]+)?)?\.(?:zip|tar\.gz)$"
)


def referenced_files(manifest_paths):
    files = set()
    for path in manifest_paths:
        with open(path, encoding="utf-8") as manifest_file:
            manifest = json.load(manifest_file)
        files.update(asset["file"] for asset in manifest["assets"].values())
    return files


def stale_assets(release, keep):
    return [
        asset
        for asset in release["assets"]
        if PACKAGE_RE.fullmatch(asset["name"]) and asset["name"] not in keep
    ]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("manifests", nargs="+")
    args = parser.parse_args()
    repository = os.environ["REPOSITORY"]
    keep = referenced_files(args.manifests)
    release = json.loads(
        subprocess.check_output(["gh", "api", f"repos/{repository}/releases/tags/nightly"])
    )
    for asset in stale_assets(release, keep):
        print(f"Deleting superseded nightly asset: {asset['name']}")
        subprocess.run(
            ["gh", "api", "--method", "DELETE", f"repos/{repository}/releases/assets/{asset['id']}"],
            check=True,
        )


if __name__ == "__main__":
    main()
