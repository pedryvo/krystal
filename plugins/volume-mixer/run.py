#!/usr/bin/env python3
"""Native V1 Kicker applet: Volume Mixer (PipeWire/WirePlumber + krystal-audio)."""

import json
import shutil
import subprocess
import sys


def query_default_volume() -> tuple[float, bool, bool]:
    """Query @DEFAULT_AUDIO_SINK@ via wpctl. Returns (volume_ratio, muted, live_available)."""
    wpctl = shutil.which("wpctl")
    if not wpctl:
        return 0.75, False, False
    try:
        proc = subprocess.run(
            [wpctl, "get-volume", "@DEFAULT_AUDIO_SINK@"],
            capture_output=True,
            text=True,
            timeout=0.3,
            check=False,
        )
        if proc.returncode != 0:
            return 0.75, False, False
        out = proc.stdout.strip()
        muted = "[MUTED]" in out
        for token in out.split():
            try:
                val = float(token)
                return max(0.0, min(1.5, val)), muted, True
            except ValueError:
                continue
    except (OSError, subprocess.TimeoutExpired):
        pass
    return 0.75, False, False


def volume_icon_name(volume: float, muted: bool) -> str:
    pct = int(round(volume * 100))
    if muted or pct <= 0:
        return "audio-volume-muted"
    if pct <= 33:
        return "audio-volume-low"
    if pct <= 66:
        return "audio-volume-medium"
    return "audio-volume-high"


def run_action(action_id: str) -> None:
    if action_id == "toggle_mute":
        wpctl = shutil.which("wpctl")
        if wpctl:
            try:
                subprocess.run(
                    [wpctl, "set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"],
                    capture_output=True,
                    text=True,
                    timeout=0.3,
                    check=False,
                )
            except (OSError, subprocess.TimeoutExpired):
                pass
    elif action_id == "open_mixer":
        mixer_bin = shutil.which("krystal-audio")
        if mixer_bin:
            try:
                subprocess.Popen(
                    [mixer_bin],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
            except OSError:
                pass


def build_widget(volume: float, muted: bool, live: bool) -> dict:
    pct = int(round(volume * 100))
    icon = volume_icon_name(volume, muted)
    label_text = "Muted" if muted else f"{pct}%"
    if not live:
        tooltip_text = f"Volume: {label_text} (fallback) — Click Mixer to open krystal-audio"
    else:
        tooltip_text = f"Volume: {label_text} — Click Mute or Mixer"

    row = {
        "type": "row",
        "spacing": "compact",
        "children": [
            {
                "type": "icon",
                "name": icon,
                "size": "small",
            },
            {
                "type": "label",
                "text": label_text,
                "muted": muted,
                "monospace": True,
            },
            {
                "type": "button",
                "id": "toggle_mute",
                "label": "Unmute" if muted else "Mute",
                "enabled": True,
                "primary": False,
            },
            {
                "type": "button",
                "id": "open_mixer",
                "label": "Mixer",
                "enabled": True,
                "primary": True,
            },
        ],
    }

    return {
        "type": "tooltip",
        "text": tooltip_text,
        "child": row,
    }


def handle_request(req: dict) -> dict:
    req_id = req.get("id", 1)
    method = req.get("method", "")
    params = req.get("params") or {}

    if method in ("render", "render_widget"):
        volume, muted, live = query_default_volume()
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(volume, muted, live),
        }

    if method == "on_action":
        action_id = str(params.get("action") or params.get("id") or "")
        run_action(action_id)
        volume, muted, live = query_default_volume()
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(volume, muted, live),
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
