#!/usr/bin/env python3
"""Native V1 Kicker applet: Media Mini Control (MPRIS / app-amarok)."""

import json
import shutil
import subprocess
import sys


def query_mpris_state() -> tuple[str, str]:
    """Query active MPRIS player via playerctl if available, else return Kadenza idle state."""
    playerctl = shutil.which("playerctl")
    if not playerctl:
        return "Stopped", "Kadenza — Ready"

    try:
        status_proc = subprocess.run(
            [playerctl, "status"],
            capture_output=True,
            text=True,
            timeout=0.2,
            check=False,
        )
        status = status_proc.stdout.strip() or "Stopped"
        if status_proc.returncode != 0:
            return "Stopped", "Kadenza — Ready"

        meta_proc = subprocess.run(
            [playerctl, "metadata", "--format", "{{artist}} - {{title}}"],
            capture_output=True,
            text=True,
            timeout=0.2,
            check=False,
        )
        track = meta_proc.stdout.strip()
        if not track or track == "-":
            track = "Kadenza — Playing" if status == "Playing" else "Kadenza — Ready"
        return status, track
    except (OSError, subprocess.TimeoutExpired):
        return "Stopped", "Kadenza — Ready"


def run_mpris_action(action_id: str) -> None:
    playerctl = shutil.which("playerctl")
    if not playerctl:
        return
    cmd_map = {
        "play_pause": "play-pause",
        "next": "next",
        "prev": "previous",
    }
    subcmd = cmd_map.get(action_id)
    if not subcmd:
        return
    try:
        subprocess.run(
            [playerctl, subcmd],
            capture_output=True,
            text=True,
            timeout=0.2,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        pass


def build_widget(status: str, track: str) -> dict:
    is_playing = status.lower() == "playing"
    return {
        "type": "row",
        "spacing": "compact",
        "children": [
            {
                "type": "icon",
                "name": "multimedia-player",
                "size": "small",
            },
            {
                "type": "button",
                "id": "play_pause",
                "label": "Pause" if is_playing else "Play",
                "enabled": True,
                "primary": True,
            },
            {
                "type": "button",
                "id": "next",
                "label": "Next",
                "enabled": True,
                "primary": False,
            },
            {
                "type": "label",
                "text": track,
                "muted": not is_playing,
                "monospace": False,
            },
        ],
    }


def handle_request(req: dict) -> dict:
    req_id = req.get("id", 1)
    method = req.get("method", "")
    params = req.get("params") or {}

    if method in ("render", "render_widget"):
        status, track = query_mpris_state()
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(status, track),
        }

    if method == "on_action":
        action_id = str(params.get("action") or params.get("id") or "")
        run_mpris_action(action_id)
        status, track = query_mpris_state()
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(status, track),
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
