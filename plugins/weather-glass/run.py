#!/usr/bin/env python3
"""Native V1 Kicker applet: Weather Glass (icon, temperature label, forecast action)."""

import json
import os
import sys

CACHE_DIR = os.environ.get("WEATHER_GLASS_CACHE_DIR", "/tmp/weather-glass-cache")
CACHE_FILE = os.path.join(CACHE_DIR, "weather.json")

DEFAULT_WEATHER = {
    "location": "Local",
    "temp_c": 22,
    "condition": "Clear",
    "icon": "weather-clear",
    "forecast": "Today: 22C Clear | Tomorrow: 24C Partly Cloudy",
    "expanded": False,
}


def load_state() -> dict:
    try:
        with open(CACHE_FILE, "r", encoding="utf-8") as fh:
            data = json.load(fh)
            if isinstance(data, dict):
                merged = dict(DEFAULT_WEATHER)
                merged.update(data)
                return merged
    except (OSError, json.JSONDecodeError):
        pass
    return dict(DEFAULT_WEATHER)


def save_state(state: dict) -> None:
    try:
        os.makedirs(CACHE_DIR, exist_ok=True)
        with open(CACHE_FILE, "w", encoding="utf-8") as fh:
            json.dump(state, fh)
    except OSError:
        pass


def build_widget(state: dict) -> dict:
    summary = f"{state['temp_c']}°C {state['condition']}"
    row = {
        "type": "row",
        "spacing": "compact",
        "children": [
            {
                "type": "icon",
                "name": str(state.get("icon", "weather-clear")),
                "size": "small",
            },
            {
                "type": "label",
                "text": summary,
                "muted": False,
                "monospace": False,
            },
            {
                "type": "button",
                "id": "toggle_forecast",
                "label": "Hide" if state.get("expanded") else "Forecast",
                "enabled": True,
                "primary": False,
            },
        ],
    }

    if state.get("expanded"):
        return {
            "type": "column",
            "spacing": "compact",
            "children": [
                row,
                {
                    "type": "label",
                    "text": str(state.get("forecast", "")),
                    "muted": True,
                    "monospace": False,
                },
            ],
        }

    return {
        "type": "tooltip",
        "text": str(state.get("forecast", summary)),
        "child": row,
    }


def handle_request(req: dict) -> dict:
    req_id = req.get("id", 1)
    method = req.get("method", "")
    params = req.get("params") or {}
    state = load_state()

    if isinstance(params, dict) and "location" in params:
        state["location"] = str(params["location"])

    if method in ("render", "render_widget"):
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(state),
        }

    if method == "on_action":
        action_id = params.get("action") or params.get("id") or ""
        if action_id == "toggle_forecast":
            state["expanded"] = not bool(state.get("expanded"))
            save_state(state)
        elif action_id == "refresh":
            save_state(state)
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
