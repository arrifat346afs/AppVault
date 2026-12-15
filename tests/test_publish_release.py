"""Publisher checks without compiling Rust, executing binaries, or contacting GitHub."""
import contextlib
import base64
import hashlib
import importlib.util
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location(
    "publish_release", Path(__file__).resolve().parents[1] / "packaging/publish-release.py"
)
publisher = importlib.util.module_from_spec(spec)
spec.loader.exec_module(publisher)

SHA = "a" * 40
REPO = "owner/AppVault"


class PublishingTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.directory = Path(self.temp.name)

    def assets(self, version="0.1.0"):
        files = {
            f"AppVault-{version}-x86_64.AppImage": b"\x7fELF\x02\x01\x01\0AI\x02payload",
            f"appvault-{version}-linux-x86_64": b"\x7fELF-native-payload",
        }
        lines = []
        for name, body in files.items():
            (self.directory / name).write_bytes(body)
            lines.append(f"{hashlib.sha256(body).hexdigest()}  {name}")
        (self.directory / "SHA256SUMS").write_text("\n".join(lines) + "\n")
        return files

    def run_publisher(self, responses, version="0.1.0"):
        arguments = ["publish-release.py", "--repo", REPO, "--version", version,
                     "--commit", SHA, "--artifacts", str(self.directory)]
        with patch.object(publisher, "gh_json", side_effect=responses), \
                patch.object(publisher.subprocess, "run") as command, \
                patch.object(sys, "argv", arguments), \
                contextlib.redirect_stdout(io.StringIO()):
            publisher.main()
        return command

    def test_matching_artifacts_are_verified(self):
        self.assets()
        files = publisher.verify_assets(self.directory, "0.1.0")
        self.assertEqual(len(files), 3)

    def test_changed_binary_is_rejected(self):
        self.assets()
        (self.directory / "appvault-0.1.0-linux-x86_64").write_bytes(b"\x7fELFtampered")
        with self.assertRaisesRegex(RuntimeError, "Checksum mismatch"):
            publisher.verify_assets(self.directory, "0.1.0")

    def test_checksum_manifest_cannot_name_other_files(self):
        self.assets()
        (self.directory / "SHA256SUMS").write_text("0" * 64 + "  ../another-file\n")
        with self.assertRaisesRegex(RuntimeError, "two expected"):
            publisher.verify_assets(self.directory, "0.1.0")

    def test_new_release_automatically_tags_the_built_commit(self):
        self.assets()
        command = self.run_publisher([None, None, [], None])
        args = command.call_args.args[0]
        self.assertEqual(args[:4], ["gh", "release", "create", "v0.1.0"])
        self.assertEqual(args[args.index("--target") + 1], SHA)
        self.assertNotIn("--verify-tag", args)
        self.assertNotIn("--prerelease", args)

    def test_prerelease_package_is_marked_as_prerelease(self):
        self.assets("0.2.0-beta.1")
        command = self.run_publisher([None, None, [], None], "0.2.0-beta.1")
        self.assertIn("--prerelease", command.call_args.args[0])

    def test_mismatched_tag_never_publishes_or_moves_the_tag(self):
        self.assets()
        with patch.object(publisher, "gh_json", return_value={"object": {"type": "commit", "sha": "b" * 40}}), \
                patch.object(publisher.subprocess, "run") as command:
            with self.assertRaisesRegex(RuntimeError, "Bump the package version"):
                publisher.release_state(REPO, "v0.1.0", SHA)
        command.assert_not_called()

    def test_annotated_tag_is_resolved_to_its_commit(self):
        responses = [{"object": {"type": "tag", "sha": "c" * 40}},
                     {"object": {"type": "commit", "sha": SHA}}, None, []]
        with patch.object(publisher, "gh_json", side_effect=responses):
            self.assertIsNone(publisher.release_state(REPO, "v0.1.0", SHA))

    def test_existing_tag_does_not_request_creation_at_an_older_commit(self):
        self.assets()
        reference = {"object": {"type": "commit", "sha": SHA}}
        command = self.run_publisher([reference, None, [], reference])
        args = command.call_args.args[0]
        self.assertIn("--verify-tag", args)
        self.assertNotIn("--target", args)

    def test_same_commit_can_finish_an_interrupted_draft(self):
        self.assets()
        draft = {"tag_name": "v0.1.0", "target_commitish": SHA, "draft": True}
        command = self.run_publisher([None, draft])
        self.assertEqual(command.call_count, 2)
        upload = command.call_args_list[0].args[0]
        publish = command.call_args_list[1].args[0]
        self.assertEqual(upload[:3], ["gh", "release", "upload"])
        self.assertIn("--clobber", upload)
        self.assertIn("--draft=false", publish)

    def test_published_immutable_release_is_preserved(self):
        self.assets()
        release = {"draft": False, "immutable": True,
                   "html_url": f"https://github.com/{REPO}/releases/tag/v0.1.0"}
        command = self.run_publisher([{"object": {"type": "commit", "sha": SHA}}, release])
        command.assert_not_called()

    def test_existing_build_uses_its_own_commit_and_version(self):
        run = {"status": "completed", "conclusion": "success", "head_repository": {"full_name": REPO},
               "event": "workflow_dispatch", "head_sha": SHA}
        artifacts = {"artifacts": [{"name": "AppVault-linux-x86_64", "expired": False}]}
        manifest = {"content": base64.b64encode(b'[package]\nname="appvault"\nversion = "0.8.0"\n').decode()}
        output = self.directory / "outputs"
        with patch.object(publisher, "gh_json", side_effect=[run, artifacts, manifest]), \
                patch.object(publisher, "release_state") as verify, \
                patch.dict(publisher.os.environ, {"GITHUB_OUTPUT": str(output)}), \
                contextlib.redirect_stdout(io.StringIO()):
            publisher.prepare_run(REPO, "12345")
        verify.assert_called_once_with(REPO, "v0.8.0", SHA)
        self.assertEqual(output.read_text(), f"version=0.8.0\ncommit={SHA}\nrun_id=12345\n")

    def test_failed_or_forked_builds_are_rejected(self):
        for run in [
            {"status": "completed", "conclusion": "failure"},
            {"status": "completed", "conclusion": "success", "head_repository": {"full_name": "fork/AppVault"}, "event": "push"},
            {"status": "completed", "conclusion": "success", "head_repository": {"full_name": REPO}, "event": "pull_request"},
        ]:
            with self.subTest(run=run), patch.object(publisher, "gh_json", return_value=run) as api:
                with self.assertRaises(RuntimeError):
                    publisher.prepare_run(REPO, "12345")
                self.assertEqual(api.call_count, 1)


if __name__ == "__main__":
    unittest.main()
