#!/usr/bin/env python3
"""Native V1 Kicker applet: SysMon Mini (CPU, RAM, and thermal monitor)."""

import glob
import json
import sys


def read_cpu_usage() -> tuple[float, str]:
    """Read aggregate CPU busy ratio from /proc/stat."""
    try:
        with open("/proc/stat", "r", encoding="utf-8") as fh:
            first_line = fh.readline().strip()
        parts = first_line.split()
        if parts and parts[0] == "cpu" and len(parts) >= 5:
            values = [int(v) for v in parts[1:8]]
            idle = values[3] + (values[4] if len(values) > 4 else 0)
            total = sum(values)
            if total > 0:
                busy = max(0.0, min(1.0, (total - idle) / total))
                return busy, f"CPU {int(round(busy * 100))}%"
    except OSError:
        pass
    return 0.0, "CPU N/A"


def read_mem_usage() -> tuple[float, str, int, int]:
    """Read memory usage ratio and MiB totals from /proc/meminfo."""
    mem_total_kb = 0
    mem_avail_kb = 0
    try:
        with open("/proc/meminfo", "r", encoding="utf-8") as fh:
            for line in fh:
                if line.startswith("MemTotal:"):
                    mem_total_kb = int(line.split()[1])
                elif line.startswith("MemAvailable:"):
                    mem_avail_kb = int(line.split()[1])
                if mem_total_kb and mem_avail_kb:
                    break
        if mem_total_kb > 0:
            used_kb = max(0, mem_total_kb - mem_avail_kb)
            ratio = max(0.0, min(1.0, used_kb / mem_total_kb))
            used_mib = used_kb // 1024
            total_mib = mem_total_kb // 1024
            return ratio, f"RAM {int(round(ratio * 100))}%", used_mib, total_mib
    except OSError:
        pass
    return 0.0, "RAM N/A", 0, 0


def read_thermal_celsius() -> float | None:
    """Read the highest available thermal zone temperature in Celsius."""
    temps: list[float] = []
    for path in sorted(glob.glob("/sys/class/thermal/thermal_zone*/temp")):
        try:
            with open(path, "r", encoding="utf-8") as fh:
                raw = fh.read().strip()
            if raw:
                temps.append(int(raw) / 1000.0)
        except (OSError, ValueError):
            continue
    return max(temps) if temps else None


def build_widget() -> dict:
    cpu_ratio, cpu_label = read_cpu_usage()
    mem_ratio, mem_label, used_mib, total_mib = read_mem_usage()
    temp_c = read_thermal_celsius()

    tooltip_parts = [
        f"CPU: {int(round(cpu_ratio * 100))}%",
        f"RAM: {used_mib} / {total_mib} MiB" if total_mib else "RAM: N/A",
    ]
    if temp_c is not None:
        tooltip_parts.append(f"Temp: {temp_c:.1f} C")

    row = {
        "type": "row",
        "spacing": "compact",
        "children": [
            {
                "type": "icon",
                "name": "utilities-system-monitor",
                "size": "small",
            },
            {
                "type": "progress_bar",
                "value": round(cpu_ratio, 4),
                "label": cpu_label,
            },
            {
                "type": "progress_bar",
                "value": round(mem_ratio, 4),
                "label": mem_label,
            },
        ],
    }

    return {
        "type": "tooltip",
        "text": " | ".join(tooltip_parts),
        "child": row,
    }


def handle_request(req: dict) -> dict:
    req_id = req.get("id", 1)
    method = req.get("method", "")
    if method in ("render", "render_widget"):
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": build_widget(),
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
