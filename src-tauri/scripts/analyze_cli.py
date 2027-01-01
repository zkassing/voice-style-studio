#!/usr/bin/env python3
"""
供 Tauri Rust 后端调用的风格分析与 Markdown 渲染脚本。
用法:
  python3 analyze_cli.py <sessions_dir> <custom_notes_file> <ai_profile_file> [export_md_path]
"""
import json
import re
import sys
from pathlib import Path

from style_analyzer import analyze_sessions, render_style_markdown


def load_json(path: Path, default):
    if not path.exists():
        return default
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return default


def main():
    if len(sys.argv) < 4:
        print("Usage: analyze_cli.py <sessions_dir> <custom_notes_file> <ai_profile_file> [export_md_path]", file=sys.stderr)
        sys.exit(2)

    sessions_dir = Path(sys.argv[1])
    custom_notes_file = Path(sys.argv[2])
    ai_profile_file = Path(sys.argv[3])
    export_md_path = Path(sys.argv[4]) if len(sys.argv) > 4 and sys.argv[4].strip() else None

    sessions = []
    if sessions_dir.exists():
        for d in sorted(sessions_dir.iterdir(), reverse=True):
            if not d.is_dir():
                continue
            meta = load_json(d / "meta.json", {})
            if not meta:
                continue
            tr = load_json(d / "transcript.json", {})
            text = tr.get("edited_text") if tr.get("edited_text") is not None else tr.get("text", "")
            meta["transcript"] = text
            meta["char_count"] = len(re.findall(r"[\u4e00-\u9fff]", text))
            sessions.append(meta)

    sessions.sort(key=lambda x: x.get("created_at", ""), reverse=True)
    analysis = analyze_sessions(sessions)
    custom_notes = custom_notes_file.read_text(encoding="utf-8") if custom_notes_file.exists() else ""
    ai_profile = ai_profile_file.read_text(encoding="utf-8").strip() if ai_profile_file.exists() else ""

    md = render_style_markdown(analysis, custom_notes=custom_notes)
    if ai_profile:
        md = md.rstrip() + "\n\n## 六、AI 深度提炼的个人口播人格与思维模型\n\n" + ai_profile + "\n"

    if export_md_path is not None:
        export_md_path.parent.mkdir(parents=True, exist_ok=True)
        tmp = export_md_path.with_suffix(".md.tmp")
        tmp.write_text(md, encoding="utf-8")
        tmp.replace(export_md_path)

    print(json.dumps({
        "analysis": analysis,
        "markdown": md,
        "ai_profile": ai_profile,
    }, ensure_ascii=False))


if __name__ == "__main__":
    main()
