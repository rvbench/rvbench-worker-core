#!/usr/bin/env python3
"""Deterministic single-file builder for crates/worker-webui/webui/console.html.

Zero Node/npm dependencies; produces identical bytes to `cargo run -p xtask -- build-ui`.
Usage:
    python crates/worker-webui/build-ui.py          # rebuild webui/console.html
    python crates/worker-webui/build-ui.py --check  # verify webui/console.html matches src-ui/
"""
from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
SRC = ROOT / "src-ui"
OUT = ROOT / "webui" / "console.html"


def read_lf(path: Path) -> str:
    return path.read_text(encoding="utf-8").replace("\r\n", "\n")


def assemble() -> str:
    head = read_lf(SRC / "head.html").rstrip("\n")
    css_parts: list[str] = []
    js_parts: list[str] = []
    for raw in read_lf(SRC / "manifest.txt").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        kind, rel = line.split(":", 1)
        body = read_lf(SRC / rel).rstrip("\n")
        if kind == "css":
            css_parts.append(f"/* ===== {rel} ===== */\n{body}")
        elif kind == "js":
            js_parts.append(f"/* ===== {rel} ===== */\n{body}")
        else:
            raise ValueError(f"unknown manifest entry kind: {kind}")

    return (
        head
        + "\n<style>\n"
        + "\n".join(css_parts)
        + "\n</style></head><body>\n"
        + '<div class="boot">正在加载控制台…</div>\n'
        + '<script>\n"use strict";\n'
        + "\n".join(js_parts)
        + "\n</script></body></html>\n"
    )


def main() -> int:
    built = assemble()
    if "--check" in sys.argv[1:]:
        current = read_lf(OUT) if OUT.is_file() else ""
        if current != built:
            print(
                f"FAIL: {OUT} is out of sync with {SRC}; run `cargo run -p xtask -- build-ui`",
                file=sys.stderr,
            )
            return 1
        print(f"ok: {OUT} matches {SRC} ({len(built)} bytes)")
        return 0
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(built.encode("utf-8"))
    print(f"wrote {OUT} ({len(built)} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
