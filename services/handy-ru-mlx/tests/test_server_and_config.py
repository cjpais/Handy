"""Isolated tests for LocalEditor HTTP server, context parsing, ticket config, and local-only defaults."""
from __future__ import annotations

import hashlib
import http.client
import json
import os
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
LOCAL_EDITOR = ROOT / "local-editor"
HOOKS_DIR = ROOT / "hooks"
for p in (str(LOCAL_EDITOR), str(HOOKS_DIR)):
    if p not in sys.path:
        sys.path.insert(0, p)

import evolve
import guard
import opencode_prompt as ocp
import prompt_gen as pgen
import server
import voice_context as vc
import voice_route as voice


class _FakeEditor:
    def raw(self, text: str, hits=()):
        return text.replace("ну, ", "").replace("Ну, ", "").strip()


class ServerAndLocalDefaultsTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp_path = Path(self._tmp.name).resolve()
        self._saved_env = {
            k: os.environ.get(k)
            for k in ("HANDY_TICKET_DIR", "HANDY_ORIGIN", "HANDY_PROJECTS_DIR", "HANDY_CONTEXT_ROOTS", "OPENCODE_API_KEY")
        }
        for k in self._saved_env:
            os.environ.pop(k, None)
        self._httpd = None
        self._thread = None
        self._orig_ensure_loaded = server._ensure_loaded_locked

    def tearDown(self) -> None:
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
        if self._thread is not None:
            self._thread.join(timeout=2)
        server._ensure_loaded_locked = self._orig_ensure_loaded
        server._clear_session_file()
        voice.clear_ticket()
        for k, v in self._saved_env.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
        self._tmp.cleanup()

    def _start_server(self, cfg_dict: dict) -> int:
        server.load_config(cfg_dict=cfg_dict)
        server.ensure_session_file(force=True)
        self._httpd = server.Server(("127.0.0.1", 0), server.Handler)
        port = self._httpd.server_port
        self._thread = threading.Thread(target=self._httpd.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        self._thread.start()
        return port

    def _request(self, port: int, method: str, path: str, body: bytes | None = None, headers: dict | None = None):
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            conn.request(method, path, body=body, headers=headers or {})
            resp = conn.getresponse()
            data = resp.read()
            return resp.status, dict(resp.getheaders()), data
        finally:
            conn.close()

    def test_memory_event_requires_auth_and_consumes_a_match_once(self) -> None:
        port = self._start_server({"token": "test-token", "ticket_dir": str(self.tmp_path)})
        key = {"digest": hashlib.sha256(b"test").hexdigest()}
        hits = [["тест", "test"]]
        event = dict(key, profile="code", hits=hits)

        def send(payload, token="test-token"):
            status, _, data = self._request(port, "POST", "/memory/event", json.dumps(payload).encode(),
                                            {"Authorization": "Bearer " + token})
            return status, json.loads(data)

        self.assertEqual(send(event, "wrong")[0], 401)
        self.assertEqual(send(dict(event, hits=[1]))[0], 400)
        self.assertEqual(send(event), (200, {"event": None}))
        self.assertEqual(send({"digest": "0" * 64}), (200, {"event": None}))
        self.assertEqual(send(key), (200, {"event": ["code", hits]}))
        self.assertEqual(send(key), (200, {"event": None}))

    def test_short_paste_invalidates_the_previous_match_without_disk_writes(self) -> None:
        metrics = server.personal.metrics
        with mock.patch.object(metrics, "root", self.tmp_path), mock.patch.object(metrics, "request", metrics.exchange):
            metrics.record("a short phrase", "code", [["test", "word"]])
            metrics.record("next", "general", [])
            self.assertIsNone(metrics.correction("a short phrase"))
            with metrics.connect() as db:
                self.assertEqual(db.execute("SELECT * FROM counts").fetchall(), [])
            self.assertFalse((self.tmp_path / "metrics.db").exists())

    def test_repeated_edits_do_not_rewrite_future_quantities(self) -> None:
        for profile in ("general", "code"):
            state = {"enabled": True, "rules": []}
            with mock.patch.object(server.personal.metrics, "correction", return_value=(profile, [])):
                for _ in range(3):
                    server.personal.observe("send forty items", "send fifty items", state)
            self.assertEqual(state["rules"][0]["state"], "pending")
            self.assertEqual(server.personal.apply("send forty items", state, profile)[0], "send forty items")

    def test_context_profiles_and_scoped_rules(self) -> None:
        metrics = server.personal.metrics
        with mock.patch.object(metrics.subprocess, "check_output", return_value='bundleID="com.google.Chrome"'):
            self.assertEqual(metrics.profile("обсудим планы"), "general")
            self.assertEqual(metrics.profile("проверь git"), "code")
        state = {"enabled": True, "rules": [
            {"a": "пример", "b": "Example", "scope": "code", "state": "active"},
        ]}
        self.assertEqual(server.personal.apply("пример", state, "general")[0], "пример")
        self.assertEqual(server.personal.apply("пример", state, "code")[0], "Example")
        self.assertEqual(server.personal.apply("пример.py", state, "code")[0], "пример.py")

    def test_voice_translate_waits_for_content_before_returning_success(self) -> None:
        port = self._start_server({"ticket_dir": str(self.tmp_path)})
        for deltas, expected in [([], 502), ([""], 502), (["", "Про", "верка"], 200)]:
            with self.subTest(deltas=deltas), mock.patch.object(ocp, "translate_stream", return_value=iter(deltas)):
                body = f"{server._session_token}\nCheck stream {expected}".encode()
                status, headers, data = self._request(port, "POST", "/voice/translate", body)
                self.assertEqual(status, expected)
                self.assertEqual(headers["Access-Control-Allow-Origin"], voice.ORIGIN)
                if expected == 502:
                    self.assertEqual(json.loads(data), {"error": "upstream_unavailable"})
                else:
                    self.assertEqual(data.decode(), "Проверка")

    def test_whisper_translation_retries_old_results_but_keeps_model_names(self) -> None:
        cache = {
            "en_prompt\0микрофон не слышит шепот": "The microphone cannot hear Whisper.",
            "en_prompt\0говорю шёпотом": "I speak with Whisper.",
            "en_prompt\0модель whisper": "The Whisper model",
        }
        with mock.patch.object(server, "_edit_cache", cache):
            self.assertIsNone(server._ecache_get("en_prompt", "Микрофон не слышит шепот"))
            self.assertIsNone(server._ecache_get("en_prompt", "Говорю шёпотом"))
            self.assertEqual(server._ecache_get("en_prompt", "Модель Whisper"), "The Whisper model")

        draft = "Микрофон не слышит шёпот, когда я использую Whisper"
        messages = ocp._build_messages("en_prompt", draft)
        self.assertIn(draft, messages[-1]["content"])
        for prompt in (messages[0]["content"], ocp._build_cli_prompt("en_prompt", draft)):
            self.assertIn("шёпот", prompt)
            self.assertIn("a whisper", prompt)
            self.assertIn("proper name Whisper", prompt)

    def test_en_prompt_omits_constraints_footer_instructions(self) -> None:
        prompt = pgen.PROMPTS["en_prompt"]
        for forbidden in (
            "Constraints:",
            "do not edit files",
            "do not touch migrations",
            "do not push",
            "read-only intent",
        ):
            self.assertNotIn(forbidden, prompt)
        self.assertIn("naturally inline", prompt)
        self.assertIn("extra sections", prompt)

    def test_split_handy_context_parser(self) -> None:
        raw = '<context>\n{"app":"Code","window":"server.py"}\n</context>\n\n<transcription>\nПривет, мир.\n</transcription>'
        ctx, text = server._split_handy_context(raw)
        self.assertEqual(ctx, '{"app":"Code","window":"server.py"}')
        self.assertEqual(text, "Привет, мир.")

        ctx2, text2 = server._split_handy_context("Обычный текст без тегов.")
        self.assertIsNone(ctx2)
        self.assertEqual(text2, "Обычный текст без тегов.")

        ctx3, text3 = server._split_handy_context("<context>   </context>\n\n<transcription>Строка 1\nСтрока 2</transcription>")
        self.assertIsNone(ctx3)
        self.assertEqual(text3, "Строка 1\nСтрока 2")

    def test_default_server_starts_without_ticket_dir_and_handles_contextual_chat(self) -> None:
        token = "a" * 64
        port = self._start_server({
            "port": 0,
            "model": "Qwen3-4B-Instruct-2507-4bit",
            "token": token,
            "prompt_backend": "local",
            "post_process_backend": "local",
            "post_process_mode": "clear",
            "route_backend": "local",
            "evolve_enabled": False,
            "lazy_local_model": True,
        })

        self.assertIsNone(voice.ticket_path)
        self.assertIsNone(server._session_path)

        # Auth checks
        status, _, _ = self._request(port, "GET", "/status")
        self.assertEqual(status, 401)
        status, _, _ = self._request(
            port, "GET", "/status", headers={"Authorization": f"Bearer {token}", "Origin": "https://evil.example"}
        )
        self.assertEqual(status, 401)

        # Valid /status
        status, _, data = self._request(port, "GET", "/status", headers={"Authorization": f"Bearer {token}"})
        self.assertEqual(status, 200)
        body = json.loads(data)
        self.assertEqual(body["prompt_backend"], "local")
        self.assertEqual(body["post_process_backend"], "local")
        self.assertFalse(body["ticket_enabled"])

        # /voice/register succeeds with ticket_path=None
        status, _, _ = self._request(
            port,
            "POST",
            "/voice/register",
            body="Привет, мир.".encode("utf-8"),
            headers={"Authorization": f"Bearer {token}", "Content-Length": str(len("Привет, мир.".encode("utf-8")))},
        )
        self.assertEqual(status, 200)

        # Contextual message unwrapped cleanly on already_clean utterance (no MLX needed)
        contextual = (
            '<context>\n{"app":"Editor","window":"main.rs"}\n</context>\n\n'
            "<transcription>\nПривет мир.\n</transcription>"
        )
        payload = json.dumps({
            "model": "Qwen3-4B-Instruct-2507-4bit",
            "messages": [
                {"role": "system", "content": "Clean up dictation punctuation."},
                {"role": "user", "content": contextual},
            ],
        }).encode("utf-8")
        status, _, data = self._request(
            port,
            "POST",
            "/v1/chat/completions",
            body=payload,
            headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        reply = json.loads(data)["choices"][0]["message"]["content"]
        self.assertEqual(reply, "Привет мир.")
        self.assertNotIn("<context>", reply)
        self.assertNotIn("<transcription>", reply)

        # Contextual message with filler goes through local editor without leaking XML
        server._ensure_loaded_locked = lambda name: _FakeEditor()
        contextual_filler = (
            '<context>\n{"app":"Editor","window":"main.rs"}\n</context>\n\n'
            "<transcription>\nНу, проверь логи в main.rs.\n</transcription>"
        )
        payload2 = json.dumps({
            "model": "Qwen3-4B-Instruct-2507-4bit",
            "messages": [
                {"role": "system", "content": "Clean up dictation punctuation."},
                {"role": "user", "content": contextual_filler},
            ],
        }).encode("utf-8")
        status, _, data = self._request(
            port,
            "POST",
            "/v1/chat/completions",
            body=payload2,
            headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        reply2 = json.loads(data)["choices"][0]["message"]["content"]
        self.assertEqual(reply2, "проверь логи в main.rs.")

    def test_configurable_t3_ticket_session_and_context_endpoints(self) -> None:
        ticket_dir = self.tmp_path / "t3-dist"
        ticket_dir.mkdir()
        proj_root = self.tmp_path / "projects" / "demo"
        (proj_root / ".git").mkdir(parents=True)
        (proj_root / ".git/HEAD").write_text("ref: refs/heads/feat/ContextCheck\n", encoding="utf-8")

        token = "b" * 64
        port = self._start_server({
            "port": 0,
            "model": "Qwen3-4B-Instruct-2507-4bit",
            "token": token,
            "prompt_backend": "local",
            "post_process_backend": "local",
            "route_backend": "local",
            "evolve_enabled": False,
            "ticket_dir": str(ticket_dir),
            "origin": "t3code://app",
            "projects_dir": str(proj_root.parent),
            "preroute_only_t3": False,
        })

        session_file = ticket_dir / "handy-session.json"
        self.assertTrue(session_file.exists())
        self.assertEqual(session_file.stat().st_mode & 0o777, 0o600)
        session_token = json.loads(session_file.read_text(encoding="utf-8"))["token"]
        self.assertEqual(len(session_token), 64)

        # Register utterance -> ticket file written with 0600
        utterance = "Почему падает тест в проекте?"
        reg_bytes = utterance.encode("utf-8")
        status, _, _ = self._request(
            port,
            "POST",
            "/voice/register",
            body=reg_bytes,
            headers={"Authorization": f"Bearer {token}", "Content-Length": str(len(reg_bytes))},
        )
        self.assertEqual(status, 200)

        ticket_file = ticket_dir / "handy-ticket.json"
        self.assertTrue(ticket_file.exists())
        self.assertEqual(ticket_file.stat().st_mode & 0o777, 0o600)
        nonce = json.loads(ticket_file.read_text(encoding="utf-8"))["nonce"]
        digest = hashlib.sha256(utterance.encode("utf-8")).hexdigest()

        # Exchange one-use ticket for route + timings JSON
        route_body = (nonce + digest).encode("ascii")
        status, _, data = self._request(
            port,
            "POST",
            "/voice/route",
            body=route_body,
            headers={
                "Host": f"127.0.0.1:{port}",
                "Origin": "t3code://app",
                "Accept": "application/json",
                "Content-Length": str(len(route_body)),
            },
        )
        self.assertEqual(status, 200)
        route_json = json.loads(data)
        self.assertEqual(route_json["route"], "why")
        self.assertIn("handoffMs", route_json["timings"])
        self.assertFalse(ticket_file.exists())

        # Replay of one-use ticket must be rejected
        status, _, _ = self._request(
            port,
            "POST",
            "/voice/route",
            body=route_body,
            headers={
                "Host": f"127.0.0.1:{port}",
                "Origin": "t3code://app",
                "Content-Length": str(len(route_body)),
            },
        )
        self.assertEqual(status, 403)

        # /voice/context accepts authorized project and rejects outside path
        ctx_body = f"{session_token}\n{proj_root}".encode("utf-8")
        status, _, data = self._request(
            port,
            "POST",
            "/voice/context",
            body=ctx_body,
            headers={"Host": f"127.0.0.1:{port}", "Origin": "t3code://app", "Content-Length": str(len(ctx_body))},
        )
        self.assertEqual(status, 200)
        self.assertIn("ContextCheck", json.loads(data)["terms"])

        outside_body = f"{session_token}\n{self.tmp_path}".encode("utf-8")
        status, _, _ = self._request(
            port,
            "POST",
            "/voice/context",
            body=outside_body,
            headers={"Host": f"127.0.0.1:{port}", "Origin": "t3code://app", "Content-Length": str(len(outside_body))},
        )
        self.assertEqual(status, 403)

        # Invalid revise payload returns 400
        bad_revise = f"{session_token}\nrevise\n{{\"draft\":\"only\"}}".encode("utf-8")
        status, _, _ = self._request(
            port,
            "POST",
            "/voice/prompt",
            body=bad_revise,
            headers={"Host": f"127.0.0.1:{port}", "Origin": "t3code://app", "Content-Length": str(len(bad_revise))},
        )
        self.assertEqual(status, 400)

    def test_local_defaults_never_transmit_externally(self) -> None:
        os.environ["OPENCODE_API_KEY"] = "sk-synthetic-should-not-be-used"
        local_cfg = json.loads((LOCAL_EDITOR / "local.example.json").read_text(encoding="utf-8"))
        self.assertEqual(local_cfg["prompt_backend"], "local")
        self.assertEqual(local_cfg["post_process_backend"], "local")
        self.assertEqual(local_cfg["route_backend"], "local")
        self.assertFalse(local_cfg["evolve_enabled"])

        with (
            mock.patch.object(ocp, "_make_conn", side_effect=AssertionError("External HTTP must not run")),
            mock.patch.object(ocp, "_run_cli", side_effect=AssertionError("External CLI must not run")),
        ):
            self.assertFalse(ocp.is_enabled(local_cfg, "clear"))
            self.assertFalse(ocp.is_translate_enabled(local_cfg))
            self.assertIsNone(ocp.classify_route("Почему падает тест?", local_cfg))
            self.assertEqual(ocp.rewrite("Ну проверь логи", "clear", local_cfg), "")
            self.assertEqual(list(ocp.rewrite_stream("Ну проверь логи", "clear", local_cfg)), [])
            self.assertEqual(list(ocp.translate_stream("Check the logs", local_cfg)), [])

        # evolve must be disabled by default and never create buffer files
        orig_buf = evolve.BUFFER_PATH
        evolve.BUFFER_PATH = self.tmp_path / "evolve_buffer.json"
        try:
            self.assertFalse(evolve.is_enabled({}))
            self.assertFalse(evolve.is_enabled(local_cfg))
            evolve.record("ну проверь гитхаб экшенс", "Check GitHub Actions", local_cfg)
            evolve.record_raw("ну проверь гитхаб экшенс", local_cfg)
            self.assertFalse(evolve.BUFFER_PATH.exists())
        finally:
            evolve.BUFFER_PATH = orig_buf

    def test_guard_preserves_meaning_and_negations(self) -> None:
        self.assertEqual(guard.checked("Ну, проверь логи", "Проверь логи."), "Проверь логи.")
        self.assertEqual(guard.checked("Не трогай main", "Трогай main"), "Не трогай main")
        self.assertEqual(guard.checked("Всё ок", "Все ок."), "Все ок.")


if __name__ == "__main__":
    unittest.main()
