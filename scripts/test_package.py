"""The release checks of scripts/package.py: the tag, plugin.json and marketplace.json must agree.

    python -I -m unittest discover -s scripts -p "test_package.py"
"""
import copy
import importlib.util
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("package", HERE / "package.py")
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)

SHA = "a" * 64


class MarketplaceChecks(unittest.TestCase):
    def setUp(self):
        self.version = package.workspace_version()
        self.doc = package.marketplace_doc(self.version, SHA)

    def refuses(self, doc, text, **kwargs):
        with self.assertRaises(ValueError) as caught:
            package.verify_marketplace(doc, self.version, **kwargs)
        self.assertIn(text, str(caught.exception))

    def test_a_consistent_release_passes(self):
        package.verify_marketplace(self.doc, self.version, tag=f"v{self.version}", sha256=SHA)

    def test_the_entry_takes_its_version_from_the_plugin_manifest(self):
        manifest = json.loads(package.COWORK_MANIFEST.read_text(encoding="utf-8"))
        self.assertEqual(self.doc["plugins"][0]["version"], manifest["version"])
        self.assertEqual(manifest["version"], self.version)

    def test_a_wrong_tag_fails(self):
        for tag in ("v0.0.1", self.version, f"V{self.version}", f"v{self.version}-rc1"):
            self.refuses(self.doc, "release tag", tag=tag)

    def test_an_edited_marketplace_version_fails(self):
        doc = copy.deepcopy(self.doc)
        doc["plugins"][0]["version"] = "0.0.1"
        self.refuses(doc, "marketplace entry version")

    def test_a_url_for_another_version_fails(self):
        doc = copy.deepcopy(self.doc)
        doc["plugins"][0]["source"]["url"] = package.release_url("0.0.1")
        self.refuses(doc, "marketplace entry url")

    def test_a_bad_sha_shape_fails(self):
        for bad in ("", "abc", "A" * 64, "g" * 64, "a" * 63, None):
            doc = copy.deepcopy(self.doc)
            doc["plugins"][0]["source"]["sha256"] = bad
            self.refuses(doc, "sha256")

    def test_a_sha_that_is_not_the_built_zip_fails(self):
        self.refuses(self.doc, "does not match the zip", sha256="b" * 64)

    def test_a_renamed_marketplace_or_plugin_fails(self):
        doc = copy.deepcopy(self.doc)
        doc["name"] = "other"
        self.refuses(doc, "marketplace name")
        doc = copy.deepcopy(self.doc)
        doc["plugins"][0]["name"] = "other"
        self.refuses(doc, "entry name")

    def test_the_source_must_be_an_archive(self):
        doc = copy.deepcopy(self.doc)
        doc["plugins"][0]["source"] = "./plugins/memb"
        self.refuses(doc, "archive source")


class SkillHeaders(unittest.TestCase):
    """A plain YAML value must not hold ": " or " #": a strict reader then drops the whole skill, silently."""

    def test_every_skill_header_is_plain_yaml(self):
        files = sorted((HERE.parent / "packages" / "cowork" / "skills").glob("*/SKILL.md"))
        self.assertGreaterEqual(len(files), 4)
        for path in files:
            lines = path.read_text(encoding="utf-8").split("---")[1].strip().splitlines()
            keys = dict(line.split(": ", 1) for line in lines)
            self.assertEqual(keys["name"], path.parent.name)
            for value in keys.values():
                if value[0] == "'" == value[-1]:
                    self.assertNotIn("'", value[1:-1].replace("''", ""), path)
                else:
                    self.assertNotRegex(value, r": | #|^[\"\[{&*!|>%@`]", path)


class CommittedFile(unittest.TestCase):
    def test_the_committed_marketplace_file_is_sound(self):
        self.assertTrue(package.MARKETPLACE_FILE.is_file(), "run the release build once to create it")
        package.check_committed()


class LinuxPackage(unittest.TestCase):
    def test_it_is_the_same_plugin_with_the_linux_program(self):
        files = package.linux_entries(b"\x7fELF")
        manifest = json.loads(files[".claude-plugin/plugin.json"])
        self.assertEqual(manifest["name"], package.PLUGIN)
        self.assertNotIn("Windows", manifest["description"])
        server = json.loads(files[".mcp.json"])["mcpServers"]["memb"]
        self.assertEqual((server["command"], server["args"]), ("sh", ["${CLAUDE_PLUGIN_ROOT}/server/memb.sh", "mcp"]))
        hooks = json.loads(files["hooks/hooks.json"])["hooks"]
        for event in hooks.values():
            hook = event[0]["hooks"][0]
            self.assertEqual((hook["command"], hook["args"][:2]), ("sh", ["${CLAUDE_PLUGIN_ROOT}/server/memb.sh", "hook"]))
        self.assertIn(b"/server/memb`", files["hooks/memories.tsx"])

    @unittest.skipIf(os.name == "nt", "a shell script")
    def test_the_launcher_finds_its_program_however_it_is_called(self):
        with tempfile.TemporaryDirectory(prefix="memb launcher ") as tmp:
            server = Path(tmp) / "server"
            server.mkdir()
            shutil.copy(package.ROOT / "packages/linux/memb.sh", server)
            program = server / "memb"
            program.write_text('#!/bin/sh\nprintf "[%s]" "$@"\n')
            (Path(tmp) / "link.sh").symlink_to("server/memb.sh")
            for script, cwd in ((server / "memb.sh", "/"), ("memb.sh", server), ("server/memb.sh", tmp), (Path(tmp) / "link.sh", "/")):
                program.chmod(0o644)  # as an installer may leave it
                run = subprocess.run(["sh", script, "a b", ""], cwd=cwd, capture_output=True, text=True)
                self.assertEqual((run.returncode, run.stdout, run.stderr), (0, "[a b][]", ""), script)

    def test_its_entry_is_optional_and_checked_like_the_other(self):
        version = package.workspace_version()
        other = "b" * 64
        doc = package.marketplace_doc(version, SHA, other)
        package.verify_marketplace(doc, version, sha256=SHA, linux_sha256=other)
        with self.assertRaises(ValueError):
            package.verify_marketplace(doc, version, linux_sha256=SHA)
        with self.assertRaises(ValueError):
            package.verify_marketplace(package.marketplace_doc(version, SHA), version, linux_sha256=other)
        doc["plugins"][1]["source"]["url"] = package.release_url(version)
        with self.assertRaises(ValueError):
            package.verify_marketplace(doc, version)


if __name__ == "__main__":
    unittest.main()
