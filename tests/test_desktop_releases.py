"""Verify that only two distinct, checked desktop downloads reach the public pages."""
import hashlib
import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location(
    "desktop_release", Path(__file__).resolve().parents[1] / "scripts" / "release-desktop.py"
)
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


class TestDesktopRelease(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.req = dict(run_id=123, commit="a" * 40, version="2026.12.12", publish_public=True)
        self.data = {"live": b"Live example", "installer": b"Installer example"}
        self.sha = {e: hashlib.sha256(data).hexdigest() for e, data in self.data.items()}
        self.pages = {}
        self.events = []
        self.refs = []
        self.damage_upload = False
        self.enterContext(patch.dict(os.environ, GITHUB_REPOSITORY="example/desktop",
                                     GITHUB_STEP_SUMMARY=str(self.work / "summary"),
                                     LIVE_SHA256=self.sha["live"], INSTALLER_SHA256=self.sha["installer"]))
        self.enterContext(patch.object(release, "gh", self.gh))
        self.enterContext(patch.object(release, "api", self.api))

    def api(self, path, *args):
        if path.startswith("releases?"):
            return list(self.pages.values())
        if path == "git/matching-refs/tags":
            return self.refs
        self.assertEqual(args, ("--method", "PATCH", "-F", "draft=false"))
        page = next(p for p in self.pages.values() if path == f"releases/{p['id']}")
        self.assertTrue(page["draft"])
        self.events.append("publish")
        page["draft"] = False
        return page

    def gh(self, *args):
        if args[:2] == ("run", "download"):
            self.assertEqual(args[2], "123")
            edition = args[args.index("--name") + 1].split("-")[1]
            image = Path(args[-1]) / f"mahi-{edition}.iso"
            image.write_bytes(self.data[edition])
            image.with_suffix(".iso.sha256").write_text(f"{self.sha[edition]}  {image.name}\n")
            return ""
        self.assertEqual(args[:2], ("release", "create"))
        self.assertIn("--draft", args)
        self.assertEqual(args[args.index("--target") + 1], self.req["commit"])
        self.events.append("draft")
        tag = args[2]
        index = args.index("--notes-file") + 1
        assets = [dict(name=f.name, size=f.stat().st_size, state="uploaded",
                       digest="sha256:" + release.digest(f)) for f in map(Path, args[index+1:])]
        if self.damage_upload and "installer" in tag:
            assets[0]["digest"] = "sha256:" + "0" * 64
        self.pages[tag] = dict(id=len(self.pages), tag_name=tag, draft=True, assets=assets,
                               target_commitish=self.req["commit"], html_url="https://example.org/" + tag,
                               name=args[args.index("--title") + 1], body=Path(args[index]).read_text().strip())
        return tag

    def test_separate_releases_and_safe_retry(self):
        release.publish(self.req, self.work)
        self.assertEqual(self.events, ["draft", "draft", "publish", "publish"])
        for edition in self.data:
            page = self.pages["desktop-" + edition + "-2026.12.12"]
            name = "MAHI-" + edition.title() + ".iso"
            self.assertEqual([f["name"] for f in page["assets"]], [name, name + ".sha256"])
            self.assertIn(self.sha[edition], page["body"])
        self.events.clear()
        with tempfile.TemporaryDirectory() as second:
            release.publish(self.req, Path(second))
        self.assertEqual(self.events, [])

    def test_corrupted_source_blocks_both(self):
        self.data["installer"] = b"unexpected"
        with self.assertRaisesRegex(ValueError, "Bad checksum"):
            release.publish(self.req, self.work)
        self.assertEqual(self.events, [])

    def test_wrong_upload_digest_keeps_both_private(self):
        self.damage_upload = True
        with self.assertRaisesRegex(ValueError, "GitHub checksum mismatch"):
            release.publish(self.req, self.work)
        self.assertEqual(self.events, ["draft", "draft"])

    def test_draft_request_does_not_publish(self):
        self.req["publish_public"] = False
        release.publish(self.req, self.work)
        self.assertEqual(self.events, ["draft", "draft"])

    def test_existing_tag_blocks_publication(self):
        self.refs.append({"ref": "refs/tags/desktop-installer-2026.12.12"})
        with self.assertRaisesRegex(ValueError, "Existing tag"):
            release.publish(self.req, self.work)
        self.assertEqual(self.events, [])

    def test_at_limit_image_is_split_and_can_be_reassembled(self):
        source = self.work / "mahi-live.iso"
        source.write_bytes(self.data["live"])
        output = self.work / "dest"
        with patch.object(release, "LIMIT", source.stat().st_size), patch.object(release, "PART_SIZE", 5):
            name, split = release.prepare(source, self.sha["live"], output, "live")
        self.assertTrue(split)
        parts = sorted(output.glob(name + ".part.*"))
        self.assertEqual(b"".join(f.read_bytes() for f in parts), self.data["live"])
        self.assertEqual((output / (name + ".parts.sha256")).read_text().splitlines(),
                         [f"{release.digest(f)}  {f.name}" for f in parts])
