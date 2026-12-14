import json
import tempfile
import unittest
from pathlib import Path

from cleanup_nightly_assets import referenced_files, stale_assets

COMMIT_A = "a" * 40
COMMIT_B = "b" * 40
CURRENT = f"pr-desk-rs-windows-x86_64-{COMMIT_A}-123-1.zip"
PREVIOUS = f"pr-desk-rs-windows-x86_64-{COMMIT_B}-122-1.zip"


def asset(asset_id, name):
    return {"id": asset_id, "name": name}


class CleanupNightlyAssetsTests(unittest.TestCase):
    def test_referenced_files_merges_manifests(self):
        with tempfile.TemporaryDirectory() as directory:
            paths = []
            for index, filename in enumerate((CURRENT, PREVIOUS)):
                path = Path(directory) / f"manifest-{index}.json"
                path.write_text(
                    json.dumps({"assets": {"windows-x86_64": {"file": filename}}}),
                    encoding="utf-8",
                )
                paths.append(path)
            self.assertEqual(referenced_files(paths), {CURRENT, PREVIOUS})

    def test_stale_assets_only_removes_unreferenced_packages(self):
        release = {
            "assets": [
                asset(1, CURRENT),
                asset(2, PREVIOUS),
                asset(3, f"pr-desk-rs-linux-x86_64-{COMMIT_B}-122-1.tar.gz"),
                asset(4, "pr-desk-rs-macos-arm64.tar.gz"),
                asset(5, "update-manifest.json"),
                asset(6, "release-notes.txt"),
            ]
        }
        self.assertEqual(
            stale_assets(release, {CURRENT, PREVIOUS}),
            [release["assets"][2], release["assets"][3]],
        )
        self.assertEqual(
            stale_assets(release, {CURRENT}),
            [release["assets"][1], release["assets"][2], release["assets"][3]],
        )

    def test_current_build_id_is_recognized(self):
        release = {"assets": [asset(1, CURRENT)]}
        self.assertEqual(stale_assets(release, set()), release["assets"])


if __name__ == "__main__":
    unittest.main()
