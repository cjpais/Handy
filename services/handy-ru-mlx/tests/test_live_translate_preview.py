"""Isolated unit tests for POST /v1/live/translate-preview and live RU->EN helpers."""
from __future__ import annotations

import http.client
import json
import os
import sys
import tempfile
import threading
import time
import types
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
import opencode_prompt as ocp
import prompt_gen as pgen
import server
import voice_context
import voice_route as voice


class _FakeEditor:
    def raw(self, text: str, hits=()):
        return text.strip()


class LiveTranslatePreviewTests(unittest.TestCase):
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
        self._orig_engine = server.engine
        self._orig_loaded = server.loaded
        self._orig_last = server.last
        self.token = "c" * 64

    def tearDown(self) -> None:
        server.cancel_live_preview()
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
        if self._thread is not None:
            self._thread.join(timeout=2)
        server._ensure_loaded_locked = self._orig_ensure_loaded
        server.engine = self._orig_engine
        server.loaded = self._orig_loaded
        server.last = self._orig_last
        server._clear_session_file()
        voice.clear_ticket()
        for k, v in self._saved_env.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
        self._tmp.cleanup()

    def _base_cfg(self, **overrides) -> dict:
        cfg = {
            "port": 0,
            "model": "Qwen3-4B-Instruct-2507-4bit",
            "token": self.token,
            "prompt_backend": "local",
            "post_process_backend": "local",
            "post_process_mode": "en_prompt",
            "route_backend": "local",
            "evolve_enabled": False,
            "lazy_local_model": True,
            "persist_cache": False,
            "server_log_enabled": True,
        }
        cfg.update(overrides)
        return cfg

    def _start_server(self, cfg_dict: dict) -> int:
        server.engine = None
        server.loaded = None
        server.load_config(cfg_dict=cfg_dict)
        self._httpd = server.Server(("127.0.0.1", 0), server.Handler)
        port = self._httpd.server_port
        self._thread = threading.Thread(
            target=self._httpd.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True
        )
        self._thread.start()
        return port

    def _request(
        self,
        port: int,
        method: str,
        path: str,
        body: bytes | None = None,
        headers: dict[str, str] | None = None,
    ) -> tuple[int, dict[str, str], bytes]:
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            req_headers = dict(headers or {})
            conn.request(method, path, body=body, headers=req_headers)
            resp = conn.getresponse()
            data = resp.read()
            return resp.status, {k.lower(): v for k, v in resp.getheaders()}, data
        finally:
            conn.close()

    def _preview_headers(self, port: int, extra: dict[str, str] | None = None) -> dict[str, str]:
        hdrs = {
            "Authorization": f"Bearer {self.token}",
            "Host": f"127.0.0.1:{port}",
            "Content-Type": "application/json",
        }
        if extra:
            hdrs.update(extra)
        return hdrs

    def test_auth_origin_host_and_size_validation(self) -> None:
        port = self._start_server(self._base_cfg())
        body = json.dumps({"text": "hello world"}).encode("utf-8")

        # Missing Authorization -> 401 + Cache-Control: no-store
        status, headers, _ = self._request(
            port, "POST", "/v1/live/translate-preview", body=body, headers={"Host": f"127.0.0.1:{port}"}
        )
        self.assertEqual(status, 401)
        self.assertEqual(headers.get("cache-control"), "no-store")

        # Wrong Bearer token -> 401
        status, headers, _ = self._request(
            port,
            "POST",
            "/v1/live/translate-preview",
            body=body,
            headers={"Authorization": "Bearer wrong", "Host": f"127.0.0.1:{port}"},
        )
        self.assertEqual(status, 401)
        self.assertEqual(headers.get("cache-control"), "no-store")

        # Origin header present -> 401 (verbatim Handler.auth())
        status, headers, _ = self._request(
            port,
            "POST",
            "/v1/live/translate-preview",
            body=body,
            headers=self._preview_headers(port, {"Origin": "https://evil.example"}),
        )
        self.assertEqual(status, 401)
        self.assertEqual(headers.get("cache-control"), "no-store")

        # Host mismatch -> 403
        status, headers, _ = self._request(
            port,
            "POST",
            "/v1/live/translate-preview",
            body=body,
            headers=self._preview_headers(port, {"Host": "evil.example:61966"}),
        )
        self.assertEqual(status, 403)
        self.assertEqual(headers.get("cache-control"), "no-store")

        # Body > 16384 -> 400
        oversized = json.dumps({"text": "a" * 17000}).encode("utf-8")
        status, headers, _ = self._request(
            port,
            "POST",
            "/v1/live/translate-preview",
            body=oversized,
            headers=self._preview_headers(port),
        )
        self.assertEqual(status, 400)
        self.assertEqual(headers.get("cache-control"), "no-store")

        # Empty body -> 400
        status, headers, _ = self._request(
            port,
            "POST",
            "/v1/live/translate-preview",
            body=b"",
            headers=self._preview_headers(port),
        )
        self.assertEqual(status, 400)
        self.assertEqual(headers.get("cache-control"), "no-store")

    def test_204_when_non_en_prompt_mode_unless_override_enabled(self) -> None:
        port = self._start_server(self._base_cfg(post_process_mode="clear"))
        body = json.dumps({"text": "проверь логи"}).encode("utf-8")

        status, headers, data = self._request(
            port, "POST", "/v1/live/translate-preview", body=body, headers=self._preview_headers(port)
        )
        self.assertEqual(status, 204)
        self.assertEqual(data, b"")
        self.assertEqual(headers.get("cache-control"), "no-store")

        # Explicit opt-in override allows preview even in clear mode
        server.cfg["live_preview_translate_enabled"] = True
        ascii_body = json.dumps({"text": "check logs"}).encode("utf-8")
        status, headers, data = self._request(
            port, "POST", "/v1/live/translate-preview", body=ascii_body, headers=self._preview_headers(port)
        )
        self.assertEqual(status, 200)
        self.assertEqual(headers.get("cache-control"), "no-store")
        self.assertEqual(json.loads(data), {"translation": "check logs", "backend": "passthrough"})

    def test_non_cyrillic_passthrough_applies_personal_dict_in_memory(self) -> None:
        port = self._start_server(self._base_cfg())

        # Plain ASCII input -> immediate 200 passthrough
        body = json.dumps({"text": "  git status --short  "}).encode("utf-8")
        status, headers, data = self._request(
            port, "POST", "/v1/live/translate-preview", body=body, headers=self._preview_headers(port)
        )
        self.assertEqual(status, 200)
        self.assertEqual(headers.get("cache-control"), "no-store")
        self.assertEqual(json.loads(data), {"translation": "git status --short", "backend": "passthrough"})

        # Personal dictionary converts Cyrillic token to ASCII -> 200 passthrough
        with mock.patch.object(server, "_apply_personal", return_value=("pytest", [("пайтест", "pytest")])):
            ru_body = json.dumps({"text": "пайтест"}).encode("utf-8")
            status, headers, data = self._request(
                port, "POST", "/v1/live/translate-preview", body=ru_body, headers=self._preview_headers(port)
            )
        self.assertEqual(status, 200)
        self.assertEqual(headers.get("cache-control"), "no-store")
        self.assertEqual(json.loads(data), {"translation": "pytest", "backend": "passthrough"})

    def test_zero_side_effects_on_caches_originals_and_hooks(self) -> None:
        port = self._start_server(
            self._base_cfg(
                prompt_backend="opencode",
                post_process_backend="opencode",
                opencode_api_key="sk-test-key",
                opencode_modes=["en_prompt"],
                notify_original_on_translate=True,
                evolve_enabled=True,
            )
        )
        with (
            mock.patch.object(ocp, "translate_preview_ru_en", return_value="check the logs"),
            mock.patch.object(evolve, "record", side_effect=AssertionError("evolve.record must not be called")),
            mock.patch.object(evolve, "record_raw", side_effect=AssertionError("evolve.record_raw must not be called")),
            mock.patch.object(voice, "register", side_effect=AssertionError("voice.register must not be called")),
            mock.patch.object(
                voice_context, "record", side_effect=AssertionError("voice_context.record must not be called")
            ),
            mock.patch.object(
                server,
                "_notify_original_async",
                side_effect=AssertionError("_notify_original_async must not be called"),
            ),
            mock.patch.object(server, "_slog", side_effect=AssertionError("_slog must not be called")),
        ):
            body = json.dumps({"text": "проверь логи", "context_en": "please"}).encode("utf-8")
            status, headers, data = self._request(
                port, "POST", "/v1/live/translate-preview", body=body, headers=self._preview_headers(port)
            )

        self.assertEqual(status, 200)
        self.assertEqual(headers.get("cache-control"), "no-store")
        self.assertEqual(json.loads(data), {"translation": "check the logs", "backend": "opencode"})
        self.assertEqual(server._edit_cache, {})
        self.assertEqual(server._originals_map, {})
        self.assertEqual(server._prompt_cache, {})
        self.assertEqual(server._translate_cache, {})

    def test_opencode_mock_path_and_helper_contract(self) -> None:
        port = self._start_server(
            self._base_cfg(
                prompt_backend="opencode",
                post_process_backend="opencode",
                opencode_api_key="sk-test-key",
                opencode_modes=["en_prompt"],
                opencode_timeout=15.0,
            )
        )
        captured: dict[str, object] = {}

        def fake_call_http_messages(messages, max_tokens, cfg, cancel_event=None, temperature=0.0, timeout=None):
            captured["messages"] = messages
            captured["max_tokens"] = max_tokens
            captured["temperature"] = temperature
            captured["timeout"] = timeout
            captured["cancel_event"] = cancel_event
            return '"check the server logs"'

        long_ctx = " ".join(f"w{i}" for i in range(25))
        body = json.dumps({"text": "проверь логи сервера", "context_en": long_ctx}).encode("utf-8")
        with mock.patch.object(ocp, "_call_http_messages", side_effect=fake_call_http_messages):
            status, headers, data = self._request(
                port, "POST", "/v1/live/translate-preview", body=body, headers=self._preview_headers(port)
            )

        self.assertEqual(status, 200)
        self.assertEqual(headers.get("cache-control"), "no-store")
        self.assertEqual(json.loads(data), {"translation": "check the server logs", "backend": "opencode"})

        # Verify zero few-shots, temperature=0.0, max_tokens formula, timeout <= 2.5s, <=15 ctx words
        messages = captured["messages"]
        self.assertIsInstance(messages, list)
        self.assertEqual(len(messages), 2)
        self.assertEqual(messages[0]["role"], "system")
        self.assertEqual(messages[0]["content"], pgen.PROMPTS["en_prompt_live"])
        self.assertEqual(messages[1]["role"], "user")
        self.assertIn("Previous English: " + " ".join(f"w{i}" for i in range(10, 25)), messages[1]["content"])
        self.assertNotIn("w9 ", messages[1]["content"])
        self.assertEqual(captured["temperature"], 0.0)
        self.assertEqual(captured["max_tokens"], 48)  # min(160, max(48, 3 * 3))
        self.assertLessEqual(captured["timeout"], 2.5)
        self.assertIsInstance(captured["cancel_event"], threading.Event)

        # Verify max_tokens scaling on medium and long texts
        with mock.patch.object(ocp, "_call_http_messages", side_effect=fake_call_http_messages):
            ocp.translate_preview_ru_en(" ".join(["слово"] * 30), "", {"opencode_api_key": "sk-test"})
            self.assertEqual(captured["max_tokens"], 90)
            ocp.translate_preview_ru_en(" ".join(["слово"] * 80), "", {"opencode_api_key": "sk-test"})
            self.assertEqual(captured["max_tokens"], 160)

    def test_cancellation_preemption_by_newer_preview_and_chat_completions(self) -> None:
        port = self._start_server(
            self._base_cfg(
                prompt_backend="opencode",
                post_process_backend="opencode",
                opencode_api_key="sk-test-key",
                opencode_modes=["en_prompt"],
            )
        )

        # 1) Second preview preempts first preview
        first_entered = threading.Event()
        first_cancelled = threading.Event()
        call_num = 0
        call_lock = threading.Lock()

        def fake_preview(text, context_en, cfg, cancel_event=None):
            nonlocal call_num
            with call_lock:
                call_num += 1
                idx = call_num
            if idx == 1:
                first_entered.set()
                if cancel_event is not None and cancel_event.wait(timeout=3.0):
                    first_cancelled.set()
                    return ""
                return "stale result"
            return "fresh preview"

        first_result: dict[str, object] = {}

        def run_first():
            body = json.dumps({"text": "первый фрагмент"}).encode("utf-8")
            st, hdrs, dat = self._request(
                port, "POST", "/v1/live/translate-preview", body=body, headers=self._preview_headers(port)
            )
            first_result["status"] = st
            first_result["headers"] = hdrs
            first_result["data"] = dat

        with mock.patch.object(ocp, "translate_preview_ru_en", side_effect=fake_preview):
            t1 = threading.Thread(target=run_first, daemon=True)
            t1.start()
            self.assertTrue(first_entered.wait(timeout=2.0))

            body2 = json.dumps({"text": "второй фрагмент"}).encode("utf-8")
            status2, headers2, data2 = self._request(
                port, "POST", "/v1/live/translate-preview", body=body2, headers=self._preview_headers(port)
            )
            t1.join(timeout=3.0)

        self.assertTrue(first_cancelled.is_set())
        self.assertEqual(first_result.get("status"), 204)
        self.assertEqual(status2, 200)
        self.assertEqual(headers2.get("cache-control"), "no-store")
        self.assertEqual(json.loads(data2), {"translation": "fresh preview", "backend": "opencode"})

        # 2) POST /v1/chat/completions preempts in-flight live preview
        preview_entered = threading.Event()
        preview_cancelled = threading.Event()

        def blocking_preview(text, context_en, cfg, cancel_event=None):
            preview_entered.set()
            if cancel_event is not None and cancel_event.wait(timeout=3.0):
                preview_cancelled.set()
                return ""
            return "should have been cancelled"

        bg_preview_res: dict[str, object] = {}

        def run_preview():
            body = json.dumps({"text": "диктант в процессе"}).encode("utf-8")
            st, _, _ = self._request(
                port, "POST", "/v1/live/translate-preview", body=body, headers=self._preview_headers(port)
            )
            bg_preview_res["status"] = st

        with (
            mock.patch.object(ocp, "translate_preview_ru_en", side_effect=blocking_preview),
            mock.patch.object(ocp, "rewrite", return_value="Final translated sentence."),
        ):
            tp = threading.Thread(target=run_preview, daemon=True)
            tp.start()
            self.assertTrue(preview_entered.wait(timeout=2.0))

            chat_payload = json.dumps({
                "model": "Qwen3-4B-Instruct-2507-4bit",
                "messages": [{"role": "user", "content": "Финальное предложение."}],
            }).encode("utf-8")
            chat_status, _, chat_data = self._request(
                port,
                "POST",
                "/v1/chat/completions",
                body=chat_payload,
                headers={"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"},
            )
            tp.join(timeout=3.0)

        self.assertTrue(preview_cancelled.is_set())
        self.assertEqual(bg_preview_res.get("status"), 204)
        self.assertEqual(chat_status, 200)
        self.assertEqual(json.loads(chat_data)["choices"][0]["message"]["content"], "Final translated sentence.")

    def test_local_mlx_cold_load_returns_204_and_never_loads_model(self) -> None:
        port = self._start_server(
            self._base_cfg(
                post_process_backend="local",
                lazy_local_model=True,
                live_preview_allow_cold_load=False,
            )
        )
        server.loaded = None
        server.engine = None
        server._ensure_loaded_locked = mock.Mock(side_effect=AssertionError("Must not cold-load model"))

        body = json.dumps({"text": "проверь тесты"}).encode("utf-8")
        status, headers, data = self._request(
            port, "POST", "/v1/live/translate-preview", body=body, headers=self._preview_headers(port)
        )
        self.assertEqual(status, 204)
        self.assertEqual(data, b"")
        self.assertEqual(headers.get("cache-control"), "no-store")
        server._ensure_loaded_locked.assert_not_called()

    def test_local_mlx_busy_mlock_returns_409(self) -> None:
        port = self._start_server(
            self._base_cfg(
                post_process_backend="local",
                lazy_local_model=True,
            )
        )
        server.loaded = server.model
        server.engine = _FakeEditor()
        server.last = time.monotonic()

        self.assertTrue(server._mlock.acquire(blocking=False))
        try:
            body = json.dumps({"text": "проверь тесты"}).encode("utf-8")
            status, headers, data = self._request(
                port, "POST", "/v1/live/translate-preview", body=body, headers=self._preview_headers(port)
            )
        finally:
            server._mlock.release()

        self.assertEqual(status, 409)
        self.assertEqual(headers.get("cache-control"), "no-store")
        self.assertEqual(json.loads(data), {})

    def test_local_mlx_warm_path_uses_en_prompt_live(self) -> None:
        port = self._start_server(self._base_cfg(post_process_backend="local"))
        fake_eng = _FakeEditor()
        server.loaded = server.model
        server.engine = fake_eng
        server.last = time.monotonic()

        captured: dict[str, object] = {}

        def fake_rewrite(text, mode, editor, cancel_event=None, timeout=None):
            captured["text"] = text
            captured["mode"] = mode
            captured["editor"] = editor
            captured["cancel_event"] = cancel_event
            captured["timeout"] = timeout
            return "check the tests"

        body = json.dumps({"text": "проверь тесты", "context_en": "first"}).encode("utf-8")
        with mock.patch.object(pgen, "rewrite", side_effect=fake_rewrite):
            status, headers, data = self._request(
                port, "POST", "/v1/live/translate-preview", body=body, headers=self._preview_headers(port)
            )

        self.assertEqual(status, 200)
        self.assertEqual(headers.get("cache-control"), "no-store")
        self.assertEqual(json.loads(data), {"translation": "check the tests", "backend": "mlx"})
        self.assertEqual(captured["mode"], "en_prompt_live")
        self.assertIs(captured["editor"], fake_eng)
        self.assertEqual(captured["text"], "Previous English: first\nRussian: проверь тесты")
        self.assertAlmostEqual(float(captured["timeout"]), 1.8, places=2)
        self.assertIsInstance(captured["cancel_event"], threading.Event)

    def test_prompt_gen_en_prompt_live_config_kv_cache_and_token_cancel(self) -> None:
        self.assertIn("en_prompt_live", pgen.PROMPTS)
        self.assertEqual(pgen.FEWSHOTS["en_prompt_live"], [])
        self.assertEqual(pgen.MAX_TOKENS["en_prompt_live"], 160)

        # Fake minimal mlx / mlx_lm modules to exercise warmup KV prefix + per-token cancel_event
        class _FakeArray:
            def __init__(self, val):
                self._val = val

            def reshape(self, *shape):
                return self

            def item(self):
                return self._val

            def __getitem__(self, item):
                return self

        fake_mx = types.ModuleType("mlx.core")
        fake_mx.array = lambda x: _FakeArray(x)
        fake_mx.eval = lambda *a, **kw: None
        fake_mx.async_eval = lambda *a, **kw: None
        fake_mx.synchronize = lambda: None
        fake_mx.argmax = lambda x, **kw: _FakeArray(x._val)

        fake_mlx_pkg = types.ModuleType("mlx")
        fake_mlx_pkg.core = fake_mx

        class _FakeCache:
            def __init__(self):
                self.state = [0]

        fake_cache_mod = types.ModuleType("mlx_lm.models.cache")
        fake_cache_mod.make_prompt_cache = lambda model: [_FakeCache()]
        fake_models_mod = types.ModuleType("mlx_lm.models")
        fake_models_mod.cache = fake_cache_mod
        fake_mlx_lm = types.ModuleType("mlx_lm")
        fake_mlx_lm.models = fake_models_mod

        class _FakeTok:
            eos_token_ids = {99}

            def apply_chat_template(self, msgs, tokenize=True, add_generation_prompt=True, enable_thinking=False):
                # Shared prefix tokens [1, 2, 3], then char-code tokens of last user content
                content = msgs[-1]["content"]
                return [1, 2, 3] + [ord(c) for c in content]

            def decode(self, ids):
                mapping = {10: "hello", 11: " world", 12: "!"}
                return "".join(mapping.get(i, "") for i in ids)

        class _FakeInnerModel:
            def __init__(self, emitted_seq, cancel_on_step=None, cancel_ev=None):
                self.emitted_seq = list(emitted_seq)
                self.calls = 0
                self.cancel_on_step = cancel_on_step
                self.cancel_ev = cancel_ev

            def __call__(self, x, cache=None):
                idx = min(self.calls, len(self.emitted_seq) - 1)
                tok = self.emitted_seq[idx]
                self.calls += 1
                if self.cancel_on_step is not None and self.calls == self.cancel_on_step and self.cancel_ev is not None:
                    self.cancel_ev.set()
                return _FakeArray(tok)

        class _FakeOuterModel:
            def __init__(self, inner):
                self.model = inner

            def __call__(self, x, cache=None):
                return x

        class _FakePromptEditor:
            def __init__(self, inner):
                self.tok = _FakeTok()
                self.model = _FakeOuterModel(inner)

            def _head(self, h):
                return h

        patched_modules = {
            "mlx": fake_mlx_pkg,
            "mlx.core": fake_mx,
            "mlx_lm": fake_mlx_lm,
            "mlx_lm.models": fake_models_mod,
            "mlx_lm.models.cache": fake_cache_mod,
        }

        with mock.patch.dict(sys.modules, patched_modules):
            # Clean completion + KV prefix cached
            inner = _FakeInnerModel([10, 11, 99])
            ed = _FakePromptEditor(inner)
            out = pgen.rewrite("Russian: привет", "en_prompt_live", ed)
            self.assertEqual(out, "hello world")
            self.assertIn("en_prompt_live", ed.prompt_caches)
            self.assertEqual(ed.prompt_caches["en_prompt_live"][0], [1, 2, 3])

            # Per-token cancellation stops loop mid-generation
            cancel_ev = threading.Event()
            inner_cancel = _FakeInnerModel([10, 11, 12, 99], cancel_on_step=2, cancel_ev=cancel_ev)
            ed_cancel = _FakePromptEditor(inner_cancel)
            ed_cancel.prompt_caches = ed.prompt_caches
            out_cancelled = pgen.rewrite("Russian: привет", "en_prompt_live", ed_cancel, cancel_event=cancel_ev)
            self.assertEqual(out_cancelled, "")
            self.assertTrue(cancel_ev.is_set())
            self.assertEqual(inner_cancel.calls, 2)

            # Wall-clock cap stops generation cleanly
            inner_slow = _FakeInnerModel([10, 11, 12, 99])
            ed_slow = _FakePromptEditor(inner_slow)
            ed_slow.prompt_caches = ed.prompt_caches
            ticks = iter([100.0, 100.5, 102.0])
            with mock.patch.object(pgen.time, "monotonic", side_effect=lambda: next(ticks)):
                out_timed_out = pgen.rewrite("Russian: привет", "en_prompt_live", ed_slow, timeout=1.8)
            self.assertEqual(out_timed_out, "")
            self.assertEqual(inner_slow.calls, 2)


if __name__ == "__main__":
    unittest.main()
