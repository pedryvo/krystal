#!/usr/bin/env python3
"""Native V1 Kicker applet: Superwhisper Dictation status & toggle."""

import json
import os
import shutil
import subprocess
import sys


def resolve_superwhisper_bin() -> str | None:
    """Resolve the superwhisper CLI binary from env, ~/.local/bin, or PATH."""
    override = os.environ.get("SUPERWHISPER_BIN", "").strip()
    if override:
        return override
    local_bin = os.path.expanduser("~/.local/bin/superwhisper")
    if os.path.isfile(local_bin) and os.access(local_bin, os.X_OK):
        return local_bin
    return shutil.which("superwhisper")


def query_superwhisper_status() -> dict:
    """Query `superwhisper status` with graceful offline fallback."""
    binary = resolve_superwhisper_bin()
    if not binary:
        return {"online": False, "ready": False, "phase": "offline", "last_text": None}

    try:
        proc = subprocess.run(
            [binary, "status"],
            capture_output=True,
            text=True,
            timeout=0.5,
            check=False,
        )
        if proc.returncode != 0 or not proc.stdout.strip():
            return {"online": False, "ready": False, "phase": "offline", "last_text": None}
        payload = json.loads(proc.stdout.strip())
        phase = str(payload.get("phase") or "idle").strip().lower()
        ready = bool(payload.get("ready", False))
        last_text = payload.get("last_dictation")
        if last_text is None and isinstance(payload.get("last"), dict):
            last_obj = payload["last"]
            last_text = last_obj.get("text") or last_obj.get("inserted_text") or last_obj.get("raw")
        return {
            "online": True,
            "ready": ready,
            "phase": phase,
            "last_text": last_text,
        }
    except (OSError, subprocess.TimeoutExpired, json.JSONDecodeError):
        return {"online": False, "ready": False, "phase": "offline", "last_text": None}


def run_toggle_action(current_phase: str) -> None:
    """Toggle dictation via `superwhisper start` / `superwhisper stop`."""
    binary = resolve_superwhisper_bin()
    if not binary:
        return
    subcmd = "stop" if current_phase in ("recording", "listening") else "start"
    try:
        subprocess.run(
            [binary, subcmd],
            capture_output=True,
            text=True,
            timeout=0.5,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        pass


def build_widget(state: dict) -> dict:
    """Build a themed WidgetNode Row with mic Icon, phase Label, and toggle Button."""
    online = bool(state.get("online", False))
    phase = str(state.get("phase") or "offline").lower()

    if not online:
        phase_text = "Dictation: Offline"
        btn_label = "Offline"
        can_toggle = False
        is_active = False
    elif phase in ("recording", "listening"):
        phase_text = "Dictation: Recording"
        btn_label = "Stop"
        can_toggle = True
        is_active = True
    elif phase in ("transcribing", "processing", "cleaning"):
        phase_text = "Dictation: Transcribing"
        btn_label = "Busy"
        can_toggle = False
        is_active = True
    else:
        phase_text = "Dictation: Idle"
        btn_label = "Dictate"
        can_toggle = True
        is_active = False

    return {
        "type": "row",
        "spacing": "compact",
        "children": [
            {
                "type": "icon",
                "name": "audio-input-microphone",
                "size": "small",
            },
            {
                "type": "label",
                "text": phase_text,
                "muted": not online,
                "monospace": False,
            },
            {
                "type": "button",
                "id": "toggle_dictation",
                "label": btn_label,
                "enabled": can_toggle,
                "primary": is_active,
            },
        ],
    }


def handle_request(req: dict) -> dict:
    req_id = req.get("id", 1)
    method = req.get("method", "")
    params = req.get("params") or {}

    if method in ("render", "render_widget"):
        state = query_superwhisper_status()
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(state),
        }

    if method == "on_action":
        action_id = str(params.get("action") or params.get("id") or "")
        state = query_superwhisper_status()
        if state["online"] and action_id in ("toggle_dictation", "toggle"):
            run_toggle_action(state["phase"])
            state = query_superwhisper_status()
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(state),
        }

    return {
        "jsonrpc": "2.0",
        "id": req_id,
        "error": {
            "code": -32601,
            "message": f"Method not found: {method}",
        },
    }


def main() -> int:
    raw = sys.stdin.read().strip()
    if not raw:
        return 0
    for line in raw.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
            resp = handle_request(req)
        except json.JSONDecodeError as exc:
            resp = {
                "jsonrpc": "2.0",
                "id": 0,
                "error": {"code": -32700, "message": f"Parse error: {exc}"},
            }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
