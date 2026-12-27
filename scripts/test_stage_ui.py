"""MyTed compatibility and trusted-bootstrap argument tests.

Archive parsing and adversarial cache tests live in SmallThingz/ui.
"""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

CLI = Path(__file__).resolve().with_name("stage_ui.py")


def digest(data):
    return hashlib.sha256(data).hexdigest()


class ConsumerStageTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.rev = "a" * 40
        self.archive = self.base / f"smallthingz-ui-{self.rev}.tar.gz"
        self.archive.write_bytes(b"fixture archive; parser is not under test")
        self.selection = self.base / "ui.sources.sha256"
        self.selection.write_bytes(b"fixture selection")
        source = b"""def stage_verified_selection(data, commit, digest, selection, selection_digest,
                             helper_digest, cache, policy, namespace):
    assert policy == 'content-json-v1' and namespace == ''
    assert commit == 'a' * 40
    return cache / 'delegated'
"""
        self.helper_sha = digest(source)
        self.helper = self.base / f"smallthingz-stage-{self.helper_sha}.py"
        self.helper.write_bytes(source)
        self.lock = self.base / "ui.lock"
        self.lock.write_text(f"_ui_commit={self.rev}\n_ui_sha256={digest(self.archive.read_bytes())}\n")
        self.stage_lock = self.base / "ui.stage.lock"
        self.stage_lock.write_text(f"_ui_helper_sha256={self.helper_sha}\n"
                                   f"_ui_selection_sha256={digest(self.selection.read_bytes())}\n")

    def invoke(self, *args, **overrides):
        env = {k: v for k, v in os.environ.items()
               if not k.startswith("SMALLTHINGZ_UI_")}
        env.update(overrides)
        return subprocess.run([sys.executable, "-I", "-B", str(CLI), *map(str, args)],
                              cwd=self.base, env=env, capture_output=True, text=True)

    def test_metadata_legacy_and_stage_pin(self):
        self.archive.unlink()
        self.helper.unlink()
        result = self.invoke("--pin")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, f"{self.rev} {self.lock.read_text().split('=')[-1].strip()}\n")
        result = self.invoke("--stage-pin")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, f"{self.helper_sha} {digest(self.selection.read_bytes())}\n")

    def test_metadata_is_data(self):
        for path, option in [(self.lock, "--pin"), (self.stage_lock, "--stage-pin")]:
            with self.subTest(option=option):
                content = path.read_bytes()
                for invalid in (content + b"echo unexpected\n", content.rstrip(b"\n"), b"x" * 300):
                    path.write_bytes(invalid)
                    self.assertNotEqual(self.invoke(option).returncode, 0)
                path.write_bytes(content)
                real = path.with_name(path.name + ".real")
                path.rename(real)
                path.symlink_to(real)
                self.assertNotEqual(self.invoke(option).returncode, 0)
                path.unlink()
                real.rename(path)

    def test_default_and_explicit_stage_arguments(self):
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "build/smallthingz/delegated")
        cache = self.base / "new-cache"
        result = self.invoke("--archive", self.archive, "--helper", self.helper, "--cache", cache)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), str(cache / "delegated"))
        result = self.invoke(SMALLTHINGZ_UI_ARCHIVE=str(self.archive),
                             SMALLTHINGZ_UI_HELPER=str(self.helper),
                             SMALLTHINGZ_UI_CACHE=str(cache))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), str(cache / "delegated"))

    def test_unverified_helper_is_not_executed(self):
        self.helper.write_bytes(b"raise AssertionError('UNVERIFIED_HELPER_EXECUTED')\n")
        result = self.invoke()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("UI helper SHA-256 mismatch", result.stderr)
        self.assertNotIn("UNVERIFIED_HELPER_EXECUTED", result.stderr)

    def test_manifest_and_archive_are_checked_before_helper(self):
        for path, error in [(self.selection, "UI selection SHA-256 mismatch"),
                            (self.archive, "UI SHA-256 mismatch")]:
            with self.subTest(error=error):
                original = path.read_bytes()
                path.write_bytes(b"tampered")
                result = self.invoke()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(error, result.stderr)
                path.write_bytes(original)


if __name__ == "__main__":
    unittest.main()
