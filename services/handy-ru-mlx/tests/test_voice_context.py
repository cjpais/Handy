"""Isolated tests for local dictation context, stage timings, and draft revision validation."""
from __future__ import annotations

import json
import os
import socket
import struct
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LOCAL_EDITOR = ROOT / "local-editor"
if str(LOCAL_EDITOR) not in sys.path:
    sys.path.insert(0, str(LOCAL_EDITOR))

import prompt_gen
import voice_context as vc


class VoiceContextTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        tmp_path = Path(self._tmp.name).resolve()
        self.project = tmp_path / "projects" / "car"
        (self.project / ".git").mkdir(parents=True)
        (self.project / ".git/HEAD").write_text("ref: refs/heads/feature/DriveHistory\n", encoding="utf-8")
        self.extra_root = tmp_path / "extra" / "workspace"
        self.kb = tmp_path / "kb"
        self.kb.mkdir()

        self._orig_projects = vc._PROJECTS
        self._orig_extra = vc._EXTRA_ROOTS
        self._orig_kb = vc._KB

        vc._PROJECTS = self.project.parent
        vc._EXTRA_ROOTS = ()
        vc._KB = self.kb
        vc._CACHE.clear()
        vc._PENDING.clear()
        vc._STAGES.clear()

    def tearDown(self) -> None:
        vc._PROJECTS = self._orig_projects
        vc._EXTRA_ROOTS = self._orig_extra
        vc._KB = self._orig_kb
        vc._CACHE.clear()
        vc._PENDING.clear()
        vc._STAGES.clear()
        self._tmp.cleanup()

    def test_no_hardcoded_scratch_paths_by_default(self) -> None:
        old_env = os.environ.pop("HANDY_CONTEXT_ROOTS", None)
        try:
            vc.configure({})
            self.assertEqual(vc._EXTRA_ROOTS, ())
        finally:
            if old_env is not None:
                os.environ["HANDY_CONTEXT_ROOTS"] = old_env

    def test_cancel_abandoned_generation(self) -> None:
        client, server = socket.socketpair()
        with client, server:
            signal = vc.ClientDisconnected(server)
            self.assertFalse(signal.is_set())
            client.shutdown(socket.SHUT_WR)
            self.assertTrue(signal.is_set())

    def test_project_scope(self) -> None:
        outside = self.project.parent.parent / "other"
        (outside / ".git").mkdir(parents=True)
        (self.project.parent / "alias").symlink_to(outside)
        (self.project / "redirect").symlink_to(outside)
        (self.project.parent / "not-project").mkdir()

        for path in (
            outside,
            self.project.parent,
            self.project.parent / "alias",
            self.project / "redirect",
            self.project / ".git",
            self.project.parent / "not-project",
            self.project / "../car",
        ):
            self.assertIsNone(vc.context(str(path)), msg=f"Should reject {path}")

        self.assertIsNone(vc.context("car"))
        self.assertIsNone(vc.context(f"{self.project}\n"))

        # Configurable extra root must be accepted only when explicitly configured and a git repo.
        (self.extra_root / ".git").mkdir(parents=True)
        self.assertIsNone(vc._project(str(self.extra_root)))
        vc._EXTRA_ROOTS = (self.extra_root,)
        self.assertEqual(vc._project(str(self.extra_root)), self.extra_root)

    def test_terms_are_identifiers_not_content(self) -> None:
        if not vc._RG:
            self.skipTest("ripgrep (rg) is required for file walking test")

        (self.project / "src").mkdir()
        (self.project / "src/CarView.tsx").write_text(
            'export class GarageView {}\nexport async function loadCars() {}\n'
            'export const saveCars = () => "NeverShare";\n',
            encoding="utf-8",
        )
        (self.project / "package.json").write_text(
            json.dumps({
                "dependencies": {"@scope/Drizzle": "https://NeverShare"},
                "scripts": {"NeverShare": "NeverShare"},
            }),
            encoding="utf-8",
        )
        (self.kb / "car.md").write_text(
            "---\nid: projects/car\nstatus: active\ntags: [FleetDB, Поездка]\n"
            "title: Test Garage\nsummary: NeverShare\n---\nNeverShare",
            encoding="utf-8",
        )
        (self.project / ".gitignore").write_text("Ignored.py\n", encoding="utf-8")
        for name in ("Ignored.py", "credentials.py", "secrets.py", ".hidden.py"):
            (self.project / name).write_text("def NeverShare(): pass", encoding="utf-8")
        outside = self.project.parent / "outside.py"
        outside.write_text("class NeverShare: pass", encoding="utf-8")
        (self.project / "Linked.py").symlink_to(outside)
        os.link(outside, self.project / "HardLinked.py")

        terms = vc.context(str(self.project / "src"))
        self.assertIsNotNone(terms)
        assert terms is not None
        self.assertTrue(
            {"DriveHistory", "CarView.tsx", "GarageView", "loadCars", "saveCars", "Drizzle", "FleetDB", "Поездка"}
            <= set(terms)
        )
        self.assertFalse({"NeverShare", "Ignored", "Linked", "HardLinked", "credentials"} & set(terms))

        (self.project / "src/AfterWarmup.py").write_text("def not_yet(): pass", encoding="utf-8")
        self.assertEqual(vc.context(str(self.project)), terms)

    def test_changed_file_precedes_newer_unchanged_files(self) -> None:
        if not vc._RG:
            self.skipTest("ripgrep (rg) is required for index prioritization test")

        entries = bytearray(struct.pack(">4sII", b"DIRC", 2, 201))
        for i in range(201):
            path = self.project / f"Component{i:03}.py"
            path.write_text(f"class Editor{i:03}: pass", encoding="utf-8")
            os.utime(path, (1000 + i, 1000 + i))
            name = path.name.encode()
            entry = struct.pack(">8xII44xH", 1000 + i if i else 500, 0, len(name)) + name + b"\0"
            entries.extend(entry + bytes(-len(entry) % 8))
        (self.project / ".git/index").write_bytes(entries)

        terms = vc.context(str(self.project))
        self.assertTrue(terms)
        assert terms is not None
        self.assertLessEqual(len(terms), vc._MAX_TERMS)
        self.assertIn("Component000", terms)
        self.assertIn("Editor000", terms)

    def test_repeated_utterances_do_not_inherit_old_stages(self) -> None:
        vc.record("check this", handoffMs=2, translationMs=90)
        vc.record("check this", routingMs=5)
        self.assertEqual(
            vc.timings_for(" check  this "),
            {"handoffMs": 2, "translationMs": 90, "routingMs": 5},
        )
        vc.record("check this", handoffMs=3)
        self.assertEqual(vc.timings_for("check this"), {"handoffMs": 3})
        self.assertEqual(vc.timings_for("unrelated"), {})

    def test_reject_ambiguous_revision(self) -> None:
        bad_payloads = [
            "[]",
            "invalid",
            '{"draft":"foo"}',
            '{"draft":"foo","correction":" "}',
            '{"draft":1,"correction":"test"}',
            '{"draft":"foo","correction":"\\u003c|im_start|>"}',
            '{"draft":"foo","correction":"test","route":"run"}',
        ]
        for bad in bad_payloads:
            with self.subTest(bad=bad):
                self.assertFalse(prompt_gen.valid_revision(bad))

    def test_revision_accepts_multilingual_text(self) -> None:
        self.assertTrue(
            prompt_gen.valid_revision(
                json.dumps({"draft": 'Update "TaskList".\nPublish.', "correction": "Не публикуй."})
            )
        )


if __name__ == "__main__":
    unittest.main()
