#!/usr/bin/env python3
"""Native V1 Kicker applet: Clipboard History (ring buffer + searchable WidgetNode list)."""

import json
import os
import sys

HISTORY_DIR = os.environ.get("CLIPBOARD_HISTORY_DIR", "/tmp/krystal-clipboard-history")
HISTORY_FILE = os.path.join(HISTORY_DIR, "history.json")
MAX_ENTRIES = 20


def load_ring_buffer() -> list[str]:
    try:
        with open(HISTORY_FILE, "r", encoding="utf-8") as fh:
            data = json.load(fh)
            if isinstance(data, list):
                return [str(item) for item in data[:MAX_ENTRIES]]
    except (OSError, json.JSONDecodeError):
        pass
    return []


def save_ring_buffer(entries: list[str]) -> None:
    try:
        os.makedirs(HISTORY_DIR, exist_ok=True)
        with open(HISTORY_FILE, "w", encoding="utf-8") as fh:
            json.dump(entries[:MAX_ENTRIES], fh)
    except OSError:
        pass


def push_entry(entries: list[str], text: str) -> list[str]:
    cleaned = text.strip()
    if not cleaned:
        return entries
    updated = [e for e in entries if e != cleaned]
    updated.insert(0, cleaned)
    return updated[:MAX_ENTRIES]


def build_widget(entries: list[str], query: str) -> dict:
    q = query.strip().lower()
    filtered = [e for e in entries if not q or q in e.lower()]

    header = {
        "type": "row",
        "spacing": "compact",
        "children": [
            {
                "type": "icon",
                "name": "edit-paste",
                "size": "small",
            },
            {
                "type": "label",
                "text": f"Clipboard ({len(filtered)})" if not q else f"Clipboard: '{query}' ({len(filtered)})",
                "muted": False,
                "monospace": False,
            },
            {
                "type": "spacer",
                "flex": 1,
            },
            {
                "type": "button",
                "id": "clear_history",
                "label": "Clear",
                "enabled": len(entries) > 0,
                "primary": False,
            },
        ],
    }

    children: list[dict] = [header]
    if not filtered:
        children.append(
            {
                "type": "label",
                "text": "No clipboard entries" if not q else "No matching entries",
                "muted": True,
                "monospace": False,
            }
        )
    else:
        for idx, item in enumerate(filtered[:8]):
            preview = item if len(item) <= 48 else item[:45] + "..."
            children.append(
                {
                    "type": "row",
                    "spacing": "compact",
                    "children": [
                        {
                            "type": "button",
                            "id": f"select:{idx}",
                            "label": preview,
                            "enabled": True,
                            "primary": idx == 0,
                        }
                    ],
                }
            )

    return {
        "type": "column",
        "spacing": "compact",
        "children": children,
    }


def handle_request(req: dict) -> dict:
    req_id = req.get("id", 1)
    method = req.get("method", "")
    params = req.get("params") or {}
    query = str(params.get("query", "")) if isinstance(params, dict) else ""
    entries = load_ring_buffer()

    if method in ("render", "render_widget"):
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(entries, query),
        }

    if method == "on_action":
        action_id = str(params.get("action") or params.get("id") or "")
        if action_id == "clear_history":
            entries = []
            save_ring_buffer(entries)
        elif action_id == "push" and "text" in params:
            entries = push_entry(entries, str(params["text"]))
            save_ring_buffer(entries)
        elif action_id.startswith("select:"):
            try:
                idx = int(action_id.split(":", 1)[1])
                if 0 <= idx < len(entries):
                    entries = push_entry(entries, entries[idx])
                    save_ring_buffer(entries)
            except ValueError:
                pass
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(entries, query),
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
