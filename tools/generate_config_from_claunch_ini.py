#!/usr/bin/env python3
"""Generate claunch2 config.json from the original CLaunch.ini.

The real CLaunch.ini repeats [Btn000]... inside every [PageNNN] section, so the
parser keeps an ordered section list instead of merging section names.

Usage:
  python3 tools/generate_config_from_claunch_ini.py CLaunch.ini config.json
"""
from __future__ import annotations

import json
import sys
from pathlib import Path

SPECIAL = {
    0x00082011: "shell:MyComputerFolder",
    0x00082003: "control.exe",
    0x00082005: "shell:Personal",
    0x0000200A: "shell:RecycleBinFolder",
    0x00014065: "rundll32.exe user32.dll,UpdatePerUserSystemParameters",
    0x00004068: "shutdown.exe /i",
}


def read_ini(path: Path) -> str:
    raw = path.read_bytes()
    if raw.startswith(b"\xff\xfe"):
        return raw[2:].decode("utf-16le", errors="replace")
    if raw.startswith(b"\xfe\xff"):
        return raw[2:].decode("utf-16be", errors="replace")
    return raw.decode("utf-8-sig", errors="replace")


def parse_ini(text: str) -> list[tuple[str, dict[str, str]]]:
    sections: list[tuple[str, dict[str, str]]] = []
    current: dict[str, str] | None = None
    for line in text.splitlines():
        line = line.strip()
        if not line or line[0] in ";#":
            continue
        if line.startswith("[") and line.endswith("]"):
            current = {}
            sections.append((line[1:-1].strip().lower(), current))
        elif "=" in line and current is not None:
            key, value = line.split("=", 1)
            current[key.strip().lower()] = value.strip()
    return sections


def get(section: dict[str, str], key: str, default: str = "") -> str:
    return section.get(key.lower(), default)


def as_int(value: str, default: int = 0) -> int:
    try:
        return int(str(value).strip())
    except ValueError:
        return default


def build_config(ini: Path) -> dict:
    sections = parse_ini(read_ini(ini))
    values = {name: data for name, data in sections}
    general = values.get("general", {})
    caption = get(general, "caption", "CLaunch")
    hide_delay = max(50, min(10000, as_int(get(general, "hidedelay", "300"), 300)))
    page_count = as_int(get(values.get("pages", {}), "count", "0"), 0)

    pages: list[dict] = []
    for page_index in range(page_count):
        page_name = f"page{page_index:03d}"
        page_pos = next((i for i, (name, _) in enumerate(sections) if name == page_name), None)
        if page_pos is None:
            continue
        page_data = sections[page_pos][1]
        page_label = get(page_data, "name", f"Page {page_index + 1}")
        items: list[dict] = []
        for name, btn in sections[page_pos + 1 :]:
            if name.startswith("page"):
                break
            if not name.startswith("btn"):
                continue
            label = get(btn, "name")
            if not label:
                continue
            file = get(btn, "file")
            parameter = get(btn, "parameter")
            directory = get(btn, "directory")
            try:
                kind = int(get(btn, "type", "0"), 16)
            except ValueError:
                kind = 0
            command = file or SPECIAL.get(kind, "")
            if not command:
                continue
            items.append({
                "label": label,
                "command": command,
                "enabled": True,
                "icon": file or None,
                "tint": None,
                "args": parameter or None,
                "working_dir": directory or None,
            })
        pages.append({"name": page_label, "items": items})

    if not pages:
        pages = [{"name": "Page 1", "items": []}]

    return {
        "version": 5,
        "rows": 2,
        "cols": 12,
        "pages": pages,
        "caption": caption,
        "edge_click": True,
        "auto_hide": True,
        "hide_delay_ms": hide_delay,
        "always_on_top": True,
        "pinned": False,
        "clipboard_enabled": True,
        "clipboard_persist": False,
        "clipboard_max_entries": 100,
        "icon_size": 32,
        "label_size": 12,
        "show_labels": True,
        "theme": "winc-paper",
    }


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    source = Path(sys.argv[1])
    target = Path(sys.argv[2])
    config = build_config(source)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(config, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    total = sum(len(page["items"]) for page in config["pages"])
    print(f"wrote {target}: {len(config['pages'])} pages, {total} items")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
