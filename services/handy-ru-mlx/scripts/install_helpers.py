"""Idempotent, upgrade-safe installation helpers for handy-ru-mlx."""
from __future__ import annotations

import argparse
import copy
import hashlib
import json
import os
import secrets
import shutil
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

DEFAULT_PORT = 61966
DEFAULT_MODEL = "Qwen3-4B-Instruct-2507-4bit"
STOCK_CUSTOM_URLS = frozenset({"", "http://localhost:11434/v1", "http://127.0.0.1:11434/v1"})


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _atomic_write_bytes(path: Path, data: bytes, mode: int = 0o644) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp_name = None
    try:
        with tempfile.NamedTemporaryFile(mode="wb", dir=path.parent, delete=False) as tmp:
            tmp_name = tmp.name
            tmp.write(data)
        os.chmod(tmp_name, mode)
        os.replace(tmp_name, path)
        tmp_name = None
    finally:
        if tmp_name:
            try:
                os.unlink(tmp_name)
            except OSError:
                pass


def _load_manifest(manifest_path: Path) -> dict[str, Any]:
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
        if isinstance(data, dict) and isinstance(data.get("files"), dict):
            return data
    except Exception:
        pass
    return {"version": 1, "files": {}}


def _save_manifest(manifest_path: Path, data: dict[str, Any]) -> None:
    raw = (json.dumps(data, ensure_ascii=False, indent=2, sort_keys=True) + "\n").encode("utf-8")
    _atomic_write_bytes(manifest_path, raw, mode=0o600)


def install_managed_bytes(
    dest: Path,
    content: bytes,
    manifest_path: Path,
    key: str,
    mode: int = 0o644,
    force: bool = False,
) -> str:
    """Install or update a managed file while preserving user customizations.

    Returns one of: 'installed', 'unchanged', 'updated', 'force-updated', 'preserved'.
    """
    manifest = _load_manifest(manifest_path)
    files = manifest["files"]
    new_hash = _sha256_bytes(content)

    if not dest.exists():
        _atomic_write_bytes(dest, content, mode=mode)
        files[key] = new_hash
        _save_manifest(manifest_path, manifest)
        return "installed"

    existing_bytes = dest.read_bytes()
    existing_hash = _sha256_bytes(existing_bytes)

    if existing_hash == new_hash:
        try:
            os.chmod(dest, mode)
        except OSError:
            pass
        if files.get(key) != new_hash:
            files[key] = new_hash
            _save_manifest(manifest_path, manifest)
        return "unchanged"

    recorded_hash = files.get(key)
    if recorded_hash and existing_hash == recorded_hash:
        _atomic_write_bytes(dest, content, mode=mode)
        files[key] = new_hash
        _save_manifest(manifest_path, manifest)
        return "updated"

    if force:
        backup = dest.with_name(f"{dest.name}.backup-{time.strftime('%Y%m%d-%H%M%S')}")
        shutil.copy2(dest, backup)
        _atomic_write_bytes(dest, content, mode=mode)
        files[key] = new_hash
        _save_manifest(manifest_path, manifest)
        return "force-updated"

    return "preserved"


def ensure_local_config(
    local_json: Path,
    default_port: int = DEFAULT_PORT,
    default_model: str = DEFAULT_MODEL,
) -> dict[str, Any]:
    """Create local.json with strictly local defaults or preserve existing config/secrets."""
    if local_json.exists():
        data = json.loads(local_json.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            raise ValueError(f"Expected JSON object in {local_json}")
        changed = False
        token = str(data.get("token") or "").strip()
        if not token:
            token = secrets.token_hex(32)
            data["token"] = token
            changed = True
        port = int(data.get("port") or default_port)
        model = str(data.get("model") or default_model)
        if changed:
            raw = (json.dumps(data, ensure_ascii=False, indent=2) + "\n").encode("utf-8")
            _atomic_write_bytes(local_json, raw, mode=0o600)
        return {"port": port, "model": model, "token": token, "created": False}

    token = secrets.token_hex(32)
    cfg = {
        "port": int(default_port),
        "model": str(default_model),
        "token": token,
        "prompt_backend": "local",
        "post_process_backend": "local",
        "post_process_mode": "clear",
        "route_backend": "local",
        "evolve_enabled": False,
        "lazy_local_model": True,
        "idle_unload_seconds": 300,
        "bg_prompt_enabled": False,
    }
    raw = (json.dumps(cfg, ensure_ascii=False, indent=2) + "\n").encode("utf-8")
    _atomic_write_bytes(local_json, raw, mode=0o600)
    return {"port": int(default_port), "model": str(default_model), "token": token, "created": True}


def _find_prompt(prompts: list[dict[str, Any]], prompt_id: str) -> dict[str, Any] | None:
    for item in prompts:
        if isinstance(item, dict) and item.get("id") == prompt_id:
            return item
    return None


def _find_provider(providers: list[dict[str, Any]], provider_id: str) -> dict[str, Any] | None:
    for item in providers:
        if isinstance(item, dict) and item.get("id") == provider_id:
            return item
    return None


def _build_fresh_settings(
    template_data: dict[str, Any],
    token: str,
    port: int,
    model: str,
) -> dict[str, Any]:
    fresh = copy.deepcopy(template_data)
    settings = fresh.setdefault("settings", {})
    local_url = f"http://127.0.0.1:{port}/v1"

    api_keys = settings.setdefault("post_process_api_keys", {})
    if isinstance(api_keys, dict):
        api_keys["custom"] = token

    models = settings.setdefault("post_process_models", {})
    if isinstance(models, dict):
        models["custom"] = model

    providers = settings.setdefault("post_process_providers", [])
    if isinstance(providers, list):
        custom = _find_provider(providers, "custom")
        if custom is not None:
            custom["base_url"] = local_url

    return fresh


def merge_settings_dict(
    existing_data: dict[str, Any] | None,
    template_data: dict[str, Any],
    token: str,
    port: int = DEFAULT_PORT,
    model: str = DEFAULT_MODEL,
) -> tuple[dict[str, Any], bool]:
    """Merge LocalEditor settings into Handy settings_store.json without clobbering user data."""
    if existing_data is None:
        return _build_fresh_settings(template_data, token, port, model), True

    before = json.dumps(existing_data, sort_keys=True, ensure_ascii=False)
    merged = copy.deepcopy(existing_data)
    settings = merged.get("settings")
    if not isinstance(settings, dict):
        settings = {}
        merged["settings"] = settings

    tmpl_settings = template_data.get("settings", {})
    local_url = f"http://127.0.0.1:{port}/v1"
    local_urls = {local_url, f"http://localhost:{port}/v1"}

    # 1. Ensure custom provider exists; update URL only if missing/stock-default.
    providers = settings.get("post_process_providers")
    if not isinstance(providers, list):
        providers = copy.deepcopy(tmpl_settings.get("post_process_providers", []))
        settings["post_process_providers"] = providers

    custom_provider = _find_provider(providers, "custom")
    migrated_from_stock_custom = False
    if custom_provider is None:
        tmpl_custom = _find_provider(tmpl_settings.get("post_process_providers", []), "custom")
        new_custom = copy.deepcopy(tmpl_custom) if tmpl_custom else {
            "allow_base_url_edit": True,
            "api_format": "openai",
            "base_url": local_url,
            "id": "custom",
            "label": "Custom",
            "models_endpoint": "/models",
            "supports_structured_output": False,
        }
        new_custom["base_url"] = local_url
        providers.append(new_custom)
        custom_targets_local = True
        migrated_from_stock_custom = True
    else:
        current_url = str(custom_provider.get("base_url") or "").strip().rstrip("/")
        if current_url in {u.rstrip("/") for u in STOCK_CUSTOM_URLS}:
            custom_provider["base_url"] = local_url
            custom_targets_local = True
            migrated_from_stock_custom = True
        elif current_url in {u.rstrip("/") for u in local_urls}:
            custom_provider["base_url"] = local_url
            custom_targets_local = True
        else:
            custom_targets_local = False

    # 2. Sync custom API key and default model only when custom points to LocalEditor.
    api_keys = settings.get("post_process_api_keys")
    if not isinstance(api_keys, dict):
        api_keys = {}
        settings["post_process_api_keys"] = api_keys
    has_other_api_keys = any(
        k != "custom" and isinstance(v, str) and v.strip()
        for k, v in api_keys.items()
    )
    if custom_targets_local:
        api_keys["custom"] = token

    models = settings.get("post_process_models")
    if not isinstance(models, dict):
        models = {}
        settings["post_process_models"] = models
    if custom_targets_local and not str(models.get("custom") or "").strip():
        models["custom"] = model

    # 3. Ensure local-ru-editor prompt exists and migrate broken legacy "${output}" prompt.
    prompts = settings.get("post_process_prompts")
    if not isinstance(prompts, list):
        prompts = []
        settings["post_process_prompts"] = prompts
    tmpl_prompts = tmpl_settings.get("post_process_prompts", [])
    tmpl_ru = _find_prompt(tmpl_prompts, "local-ru-editor")
    if tmpl_ru is not None:
        existing_ru = _find_prompt(prompts, "local-ru-editor")
        if existing_ru is None:
            prompts.append(copy.deepcopy(tmpl_ru))
        elif isinstance(existing_ru.get("prompt"), str) and existing_ru["prompt"].strip() == "${output}":
            existing_ru["prompt"] = tmpl_ru["prompt"]

    # 4. Wire top-level post-processing defaults only for unconfigured stock installs or missing keys.
    existing_profiles = settings.get("app_profiles")
    has_profiles = isinstance(existing_profiles, list) and len(existing_profiles) > 0
    unconfigured_stock = (
        custom_targets_local
        and migrated_from_stock_custom
        and not settings.get("post_process_enabled", False)
        and not has_profiles
        and not has_other_api_keys
    )
    if unconfigured_stock:
        settings["post_process_enabled"] = True
        settings["post_process_provider_id"] = "custom"
        settings["post_process_selected_prompt_id"] = "local-ru-editor"
    else:
        if "post_process_provider_id" not in settings and custom_targets_local:
            settings["post_process_provider_id"] = "custom"
        if "post_process_selected_prompt_id" not in settings:
            settings["post_process_selected_prompt_id"] = "local-ru-editor"
        if "post_process_enabled" not in settings and custom_targets_local:
            settings["post_process_enabled"] = True

    after = json.dumps(merged, sort_keys=True, ensure_ascii=False)
    return merged, (after != before)


def merge_settings_file(
    template_path: Path,
    dest_path: Path,
    token: str,
    port: int = DEFAULT_PORT,
    model: str = DEFAULT_MODEL,
) -> tuple[str, Path | None]:
    """Create or safely merge Handy settings_store.json. Returns (status, backup_path)."""
    template_data = json.loads(template_path.read_text(encoding="utf-8"))
    if not dest_path.exists():
        fresh, _ = merge_settings_dict(None, template_data, token, port=port, model=model)
        raw = (json.dumps(fresh, ensure_ascii=False, indent=2) + "\n").encode("utf-8")
        _atomic_write_bytes(dest_path, raw, mode=0o600)
        return "created", None

    existing_data = json.loads(dest_path.read_text(encoding="utf-8"))
    merged, changed = merge_settings_dict(existing_data, template_data, token, port=port, model=model)
    if not changed:
        return "unchanged", None

    backup = dest_path.with_name(f"settings_store.backup-{time.strftime('%Y%m%d-%H%M%S')}.json")
    _atomic_write_bytes(backup, dest_path.read_bytes(), mode=0o600)
    raw = (json.dumps(merged, ensure_ascii=False, indent=2) + "\n").encode("utf-8")
    _atomic_write_bytes(dest_path, raw, mode=0o600)
    return "merged", backup


def render_hook_bytes(source: Path, python_bin: str) -> bytes:
    lines = source.read_text(encoding="utf-8").splitlines(keepends=True)
    body = "".join(lines[1:]) if lines and lines[0].startswith("#!") else "".join(lines)
    return (f"#!{python_bin} -IS\n" + body).encode("utf-8")


def render_plist_bytes(template_path: Path, home_dir: str) -> bytes:
    content = template_path.read_text(encoding="utf-8").replace("__HOME__", home_dir)
    return content.encode("utf-8")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="handy-ru-mlx installation helpers")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_file = sub.add_parser("install-file")
    p_file.add_argument("--src", required=True)
    p_file.add_argument("--dst", required=True)
    p_file.add_argument("--manifest", required=True)
    p_file.add_argument("--key", required=True)
    p_file.add_argument("--mode", default="644")
    p_file.add_argument("--force", action="store_true")

    p_hook = sub.add_parser("install-hook")
    p_hook.add_argument("--src", required=True)
    p_hook.add_argument("--dst", required=True)
    p_hook.add_argument("--python-bin", required=True)
    p_hook.add_argument("--manifest", required=True)
    p_hook.add_argument("--key", required=True)
    p_hook.add_argument("--force", action="store_true")

    p_plist = sub.add_parser("install-plist")
    p_plist.add_argument("--src", required=True)
    p_plist.add_argument("--dst", required=True)
    p_plist.add_argument("--home-dir", required=True)
    p_plist.add_argument("--manifest", required=True)
    p_plist.add_argument("--key", required=True)
    p_plist.add_argument("--force", action="store_true")

    p_local = sub.add_parser("ensure-local-config")
    p_local.add_argument("--path", required=True)
    p_local.add_argument("--port", type=int, default=DEFAULT_PORT)
    p_local.add_argument("--model", default=DEFAULT_MODEL)

    p_settings = sub.add_parser("merge-settings")
    p_settings.add_argument("--template", required=True)
    p_settings.add_argument("--dst", required=True)
    p_settings.add_argument("--token", required=True)
    p_settings.add_argument("--port", type=int, default=DEFAULT_PORT)
    p_settings.add_argument("--model", default=DEFAULT_MODEL)

    args = parser.parse_args(argv)

    if args.cmd == "install-file":
        status = install_managed_bytes(
            Path(args.dst),
            Path(args.src).read_bytes(),
            Path(args.manifest),
            args.key,
            mode=int(args.mode, 8),
            force=args.force,
        )
        print(status)
        return 0

    if args.cmd == "install-hook":
        status = install_managed_bytes(
            Path(args.dst),
            render_hook_bytes(Path(args.src), args.python_bin),
            Path(args.manifest),
            args.key,
            mode=0o755,
            force=args.force,
        )
        print(status)
        return 0

    if args.cmd == "install-plist":
        status = install_managed_bytes(
            Path(args.dst),
            render_plist_bytes(Path(args.src), args.home_dir),
            Path(args.manifest),
            args.key,
            mode=0o600,
            force=args.force,
        )
        print(status)
        return 0

    if args.cmd == "ensure-local-config":
        info = ensure_local_config(Path(args.path), default_port=args.port, default_model=args.model)
        print(json.dumps(info))
        return 0

    if args.cmd == "merge-settings":
        status, backup = merge_settings_file(
            Path(args.template),
            Path(args.dst),
            args.token,
            port=args.port,
            model=args.model,
        )
        print(json.dumps({"status": status, "backup": str(backup) if backup else None}))
        return 0

    return 1


if __name__ == "__main__":
    sys.exit(main())
