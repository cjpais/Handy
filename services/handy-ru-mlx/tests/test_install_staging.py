"""Isolated temp-HOME tests for clean install, idempotency, upgrade preservation, and repo hygiene."""
from __future__ import annotations

import http.client
import importlib.util
import json
import os
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS_DIR = ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import install_helpers as ih

EXPECTED_EDITOR_FILES = (
    "editcore.py",
    "evolve.py",
    "fastcore.py",
    "guard.py",
    "opencode_prompt.py",
    "prompt_gen.py",
    "server.py",
    "voice_context.py",
    "voice_route.py",
)


class InstallStagingAndUpgradeTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp_home = Path(self._tmp.name).resolve() / "home"
        self.tmp_home.mkdir(parents=True)
        self.handy_dir = self.tmp_home / "Library/Application Support/com.pais.handy"
        self.hooks_dir = self.handy_dir / "hooks"
        self.editor_dir = self.handy_dir / "LocalEditor"
        self.launch_dir = self.tmp_home / "Library/LaunchAgents"

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run_installer(self, *extra_args: str, env_overrides: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        env = os.environ.copy()
        env["HOME"] = str(self.tmp_home)
        for k in ("HANDY_TICKET_DIR", "HANDY_ORIGIN", "HANDY_PROJECTS_DIR", "HANDY_CONTEXT_ROOTS", "OPENCODE_API_KEY"):
            env.pop(k, None)
        if env_overrides:
            env.update(env_overrides)
        return subprocess.run(
            ["bash", str(ROOT / "install.sh"), "--skip-brew", "--skip-venv", "--skip-models", "--no-start", *extra_args],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )

    def test_clean_install_stages_all_files_and_boots_staged_server(self) -> None:
        res = self._run_installer()
        self.assertEqual(res.returncode, 0, msg=f"stderr={res.stderr}\nstdout={res.stdout}")

        # All LocalEditor modules installed (including opencode_prompt, evolve, voice_context)
        for name in EXPECTED_EDITOR_FILES:
            self.assertTrue((self.editor_dir / name).is_file(), msg=f"Missing LocalEditor/{name}")

        # Hooks installed with right permissions
        hook_bin = self.hooks_dir / "transcription"
        self.assertTrue(hook_bin.is_file())
        self.assertTrue(bool(hook_bin.stat().st_mode & stat.S_IXUSR))
        self.assertTrue((self.hooks_dir / "personal.py").is_file())
        self.assertTrue((self.hooks_dir / "ru.json").is_file())
        personal_json = self.hooks_dir / "personal.json"
        self.assertTrue(personal_json.is_file())
        self.assertEqual(personal_json.stat().st_mode & 0o777, 0o600)

        # local.json has strict local-only defaults and 0600 permissions
        local_json = self.editor_dir / "local.json"
        self.assertEqual(local_json.stat().st_mode & 0o777, 0o600)
        local_cfg = json.loads(local_json.read_text(encoding="utf-8"))
        self.assertEqual(len(local_cfg["token"]), 64)
        self.assertEqual(local_cfg["port"], 61966)
        self.assertEqual(local_cfg["prompt_backend"], "local")
        self.assertEqual(local_cfg["post_process_backend"], "local")
        self.assertEqual(local_cfg["route_backend"], "local")
        self.assertFalse(local_cfg["evolve_enabled"])

        # settings_store.json matches local token, keeps context sharing opt-in, and has NO ${output}
        settings_path = self.handy_dir / "settings_store.json"
        self.assertEqual(settings_path.stat().st_mode & 0o777, 0o600)
        settings = json.loads(settings_path.read_text(encoding="utf-8"))["settings"]
        self.assertEqual(settings["post_process_api_keys"]["custom"], local_cfg["token"])
        self.assertFalse(settings["context_aware_post_processing"])
        for prompt in settings["post_process_prompts"]:
            self.assertNotIn("${output}", prompt["prompt"], msg=f"Prompt {prompt['id']} still contains ${{output}}")

        # LaunchAgent plist rendered with temp HOME and 0600 permissions
        plist = self.launch_dir / "local.handy.qwen-editor.plist"
        self.assertTrue(plist.is_file())
        self.assertEqual(plist.stat().st_mode & 0o777, 0o600)
        plist_text = plist.read_text(encoding="utf-8")
        self.assertIn(str(self.tmp_home), plist_text)
        self.assertNotIn("__HOME__", plist_text)

        # Make the profile deterministic even on a developer desktop.
        self.assertTrue((self.hooks_dir / "metrics.py").is_file())
        contexts = self.hooks_dir / "contexts.json"
        self.assertEqual(json.loads(contexts.read_text())["apps"]["com.t3tools.t3code"], "code")
        contexts.write_text(json.dumps({"apps": {}, "default": "code", "blocked": []}))
        # Smoke-test staged transcription hook
        hook_run = subprocess.run(
            [str(hook_bin)],
            input="эм проверь пулл реквест на гитхабе",
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertIn("pull request", hook_run.stdout)
        self.assertIn("GitHub", hook_run.stdout)

        # Smoke-test staged server.py directly from staged LocalEditor directory
        smoke_code = f"""
import http.client, json, sys, threading
sys.path.insert(0, {str(self.editor_dir)!r})
import server
cfg = server.load_config({str(local_json)!r})
httpd = server.Server(('127.0.0.1', 0), server.Handler)
port = httpd.server_port
t = threading.Thread(target=httpd.serve_forever, kwargs={{'poll_interval': 0.05}}, daemon=True)
t.start()
try:
    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
    conn.request('GET', '/status', headers={{'Authorization': 'Bearer ' + cfg['token']}})
    r = conn.getresponse()
    assert r.status == 200, r.status
    st = json.loads(r.read())
    assert st['ticket_enabled'] is False
    assert st['prompt_backend'] == 'local'

    payload = json.dumps({{
        'model': cfg['model'],
        'messages': [
            {{'role': 'system', 'content': 'Clean text.'}},
            {{'role': 'user', 'content': '<context>\\n{{"app":"IDE"}}\\n</context>\\n\\n<transcription>\\nГотово.\\n</transcription>'}},
        ],
    }}).encode('utf-8')
    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
    conn.request('POST', '/v1/chat/completions', body=payload, headers={{
        'Authorization': 'Bearer ' + cfg['token'],
        'Content-Type': 'application/json',
    }})
    r2 = conn.getresponse()
    assert r2.status == 200, r2.status
    out = json.loads(r2.read())['choices'][0]['message']['content']
    assert out == 'Готово.', repr(out)
finally:
    httpd.shutdown()
    httpd.server_close()
    t.join(timeout=2)
"""
        staged_check = subprocess.run(
            [sys.executable, "-I", "-c", smoke_code],
            env={"HOME": str(self.tmp_home), "PATH": os.environ.get("PATH", "/usr/bin:/bin")},
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(staged_check.returncode, 0, msg=f"stderr={staged_check.stderr}\nstdout={staged_check.stdout}")

        # Second run is strictly idempotent (same token, no redundant settings backup)
        res2 = self._run_installer()
        self.assertEqual(res2.returncode, 0, msg=res2.stderr)
        local_cfg2 = json.loads(local_json.read_text(encoding="utf-8"))
        self.assertEqual(local_cfg2["token"], local_cfg["token"])
        self.assertEqual(list(self.handy_dir.glob("settings_store.backup-*.json")), [])

    def test_upgrade_preserves_profiles_secrets_and_customized_hooks_and_editor(self) -> None:
        self.hooks_dir.mkdir(parents=True)
        self.editor_dir.mkdir(parents=True)
        self.launch_dir.mkdir(parents=True)

        # Pre-existing user customizations & secrets (simulating pre-manifest install missing new files)
        custom_hook = "#!/usr/bin/env python3\n# USER CUSTOM HOOK\nimport sys; sys.stdout.write(sys.stdin.read())\n"
        (self.hooks_dir / "transcription").write_text(custom_hook, encoding="utf-8")
        os.chmod(self.hooks_dir / "transcription", 0o755)

        custom_personal = {"enabled": True, "rules": [{"a": "тестслово", "b": "TestWord", "n": 3, "state": "active"}]}
        (self.hooks_dir / "personal.json").write_text(json.dumps(custom_personal), encoding="utf-8")
        os.chmod(self.hooks_dir / "personal.json", 0o600)

        custom_server = "# USER CUSTOMIZED LOCAL EDITOR\n"
        (self.editor_dir / "server.py").write_text(custom_server, encoding="utf-8")

        existing_token = "c" * 64
        existing_local = {
            "port": 61977,
            "model": "Qwen2.5-1.5B-Instruct-4bit",
            "token": existing_token,
            "prompt_backend": "opencode",
            "post_process_backend": "opencode",
            "opencode_api_key": "sk-synthetic-opencode-secret",
            "ticket_dir": str(self.tmp_home / "custom-t3"),
        }
        (self.editor_dir / "local.json").write_text(json.dumps(existing_local), encoding="utf-8")

        existing_settings = {
            "settings": {
                "app_profiles_enabled": True,
                "app_profiles": [
                    {
                        "id": "dev-ide",
                        "name": "Dev IDE",
                        "bundle_ids": ["com.example.ide"],
                        "post_process_enabled": True,
                        "post_process_selected_prompt_id": "local-ru-editor",
                    }
                ],
                "bindings": {"transcribe": {"id": "transcribe", "current_binding": "f19", "default_binding": "option+space"}},
                "context_aware_post_processing": True,
                "custom_words": ["SyntheticWord"],
                "selected_microphone": "Desk Mic",
                "post_process_enabled": False,
                "post_process_provider_id": "custom",
                "post_process_selected_prompt_id": "user-custom-prompt",
                "post_process_api_keys": {
                    "openai": "sk-synthetic-openai-secret",
                    "anthropic": "sk-synthetic-ant-secret",
                    "custom": "stale-old-token",
                },
                "post_process_models": {
                    "openai": "gpt-4o-mini",
                    "custom": "Qwen2.5-1.5B-Instruct-4bit",
                },
                "post_process_providers": [
                    {"id": "openai", "label": "OpenAI", "base_url": "https://api.openai.com/v1", "api_format": "openai"},
                    {"id": "custom", "label": "Custom", "base_url": "http://127.0.0.1:61977/v1", "api_format": "openai"},
                ],
                "post_process_prompts": [
                    {"id": "local-ru-editor", "name": "Локальная редактура Qwen", "prompt": "${output}"},
                    {"id": "user-custom-prompt", "name": "My Custom Prompt", "prompt": "Keep formatting intact."},
                ],
            }
        }
        settings_path = self.handy_dir / "settings_store.json"
        settings_path.write_text(json.dumps(existing_settings, ensure_ascii=False, indent=2), encoding="utf-8")

        res = self._run_installer()
        self.assertEqual(res.returncode, 0, msg=f"stderr={res.stderr}\nstdout={res.stdout}")

        # Customized files preserved verbatim
        self.assertEqual((self.hooks_dir / "transcription").read_text(encoding="utf-8"), custom_hook)
        self.assertEqual(json.loads((self.hooks_dir / "personal.json").read_text(encoding="utf-8")), custom_personal)
        self.assertEqual((self.editor_dir / "server.py").read_text(encoding="utf-8"), custom_server)

        # Missing new modules were installed during upgrade
        for name in ("opencode_prompt.py", "evolve.py", "voice_context.py"):
            self.assertTrue((self.editor_dir / name).is_file(), msg=f"Upgrade failed to install missing {name}")

        # local.json preserved untouched including secrets & custom port/ticket_dir
        self.assertEqual(json.loads((self.editor_dir / "local.json").read_text(encoding="utf-8")), existing_local)

        # settings_store.json backed up & safely merged
        backups = list(self.handy_dir.glob("settings_store.backup-*.json"))
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].stat().st_mode & 0o777, 0o600)

        merged = json.loads(settings_path.read_text(encoding="utf-8"))["settings"]
        self.assertEqual(merged["app_profiles"], existing_settings["settings"]["app_profiles"])
        self.assertEqual(merged["bindings"], existing_settings["settings"]["bindings"])
        self.assertTrue(merged["context_aware_post_processing"])
        self.assertEqual(merged["custom_words"], ["SyntheticWord"])
        self.assertEqual(merged["selected_microphone"], "Desk Mic")
        self.assertFalse(merged["post_process_enabled"])
        self.assertEqual(merged["post_process_selected_prompt_id"], "user-custom-prompt")
        self.assertEqual(merged["post_process_api_keys"]["openai"], "sk-synthetic-openai-secret")
        self.assertEqual(merged["post_process_api_keys"]["anthropic"], "sk-synthetic-ant-secret")
        self.assertEqual(merged["post_process_api_keys"]["custom"], existing_token)
        self.assertEqual(merged["post_process_models"]["custom"], "Qwen2.5-1.5B-Instruct-4bit")

        prompts_by_id = {p["id"]: p for p in merged["post_process_prompts"]}
        self.assertIn("user-custom-prompt", prompts_by_id)
        self.assertEqual(prompts_by_id["user-custom-prompt"]["prompt"], "Keep formatting intact.")
        self.assertNotIn("${output}", prompts_by_id["local-ru-editor"]["prompt"])
        self.assertTrue(prompts_by_id["local-ru-editor"]["prompt"].strip())

    def test_merge_preserves_third_party_custom_endpoint_and_upgrades_stock_handy(self) -> None:
        tmpl = json.loads((ROOT / "config/settings_store.template.json").read_text(encoding="utf-8"))

        # Case 1: User pointed custom provider to their own remote LLM + secret -> preserve both
        third_party = {
            "settings": {
                "context_aware_post_processing": False,
                "post_process_enabled": True,
                "post_process_provider_id": "custom",
                "post_process_api_keys": {"custom": "sk-synthetic-third-party-secret"},
                "post_process_models": {"custom": "my-model"},
                "post_process_providers": [
                    {"id": "custom", "label": "Custom", "base_url": "https://my-llm.example/v1", "api_format": "openai"}
                ],
                "post_process_prompts": [],
            }
        }
        merged, changed = ih.merge_settings_dict(third_party, tmpl, token="d" * 64, port=61966, model="Qwen3-4B-Instruct-2507-4bit")
        self.assertTrue(changed)
        self.assertFalse(merged["settings"]["context_aware_post_processing"])
        self.assertEqual(merged["settings"]["post_process_providers"][0]["base_url"], "https://my-llm.example/v1")
        self.assertEqual(merged["settings"]["post_process_api_keys"]["custom"], "sk-synthetic-third-party-secret")
        self.assertEqual(merged["settings"]["post_process_models"]["custom"], "my-model")

        # Case 2: Unconfigured stock Handy install (localhost:11434 default) -> wires LocalEditor cleanly
        stock_handy = {
            "settings": {
                "app_profiles": [],
                "post_process_enabled": False,
                "post_process_provider_id": "openai",
                "post_process_selected_prompt_id": "default_improve_transcriptions",
                "post_process_api_keys": {"openai": "", "custom": ""},
                "post_process_models": {"openai": "gpt-4o-mini", "custom": ""},
                "post_process_providers": [
                    {"id": "openai", "label": "OpenAI", "base_url": "https://api.openai.com/v1", "api_format": "openai"},
                    {"id": "custom", "label": "Custom", "base_url": "http://localhost:11434/v1", "api_format": "openai"},
                ],
                "post_process_prompts": [
                    {"id": "default_improve_transcriptions", "name": "Improve Transcriptions", "prompt": "Clean it."}
                ],
            }
        }
        merged2, changed2 = ih.merge_settings_dict(stock_handy, tmpl, token="e" * 64, port=61966, model="Qwen3-4B-Instruct-2507-4bit")
        self.assertTrue(changed2)
        s2 = merged2["settings"]
        self.assertTrue(s2["post_process_enabled"])
        self.assertEqual(s2["post_process_provider_id"], "custom")
        self.assertEqual(s2["post_process_selected_prompt_id"], "local-ru-editor")
        self.assertFalse(s2.get("context_aware_post_processing", False))
        self.assertEqual(s2["post_process_api_keys"]["custom"], "e" * 64)
        self.assertEqual(s2["post_process_models"]["custom"], "Qwen3-4B-Instruct-2507-4bit")
        custom_p = next(p for p in s2["post_process_providers"] if p["id"] == "custom")
        self.assertEqual(custom_p["base_url"], "http://127.0.0.1:61966/v1")

    def test_managed_file_updates_unmodified_and_preserves_customized_until_force(self) -> None:
        manifest = self.tmp_home / "manifest.json"
        dest = self.tmp_home / "demo.py"

        self.assertEqual(ih.install_managed_bytes(dest, b"v1\n", manifest, "demo.py"), "installed")
        self.assertEqual(ih.install_managed_bytes(dest, b"v1\n", manifest, "demo.py"), "unchanged")
        # Unmodified managed file updates cleanly
        self.assertEqual(ih.install_managed_bytes(dest, b"v2\n", manifest, "demo.py"), "updated")
        self.assertEqual(dest.read_bytes(), b"v2\n")

        # User edits file -> preserved on normal upgrade
        dest.write_bytes(b"user-custom\n")
        self.assertEqual(ih.install_managed_bytes(dest, b"v3\n", manifest, "demo.py"), "preserved")
        self.assertEqual(dest.read_bytes(), b"user-custom\n")

        # Force upgrade backs up user edit and installs v3
        self.assertEqual(ih.install_managed_bytes(dest, b"v3\n", manifest, "demo.py", force=True), "force-updated")
        self.assertEqual(dest.read_bytes(), b"v3\n")
        backups = list(self.tmp_home.glob("demo.py.backup-*"))
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_bytes(), b"user-custom\n")

    def test_installer_never_installs_stock_handy_and_repo_is_portable(self) -> None:
        install_sh = (ROOT / "install.sh").read_text(encoding="utf-8")
        self.assertNotIn("brew install --cask handy", install_sh)

        forbidden = ("/Users/", "glasshouse", ".t3/scratch", "автодок", "бэмвэшку")
        for path in ROOT.rglob("*"):
            if not path.is_file() or "tests" in path.parts or "__pycache__" in path.parts:
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
            for needle in forbidden:
                self.assertNotIn(needle, text, msg=f"Forbidden personal string {needle!r} found in {path}")


if __name__ == "__main__":
    unittest.main()
