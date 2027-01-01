#!/usr/bin/env python3
"""
使用本机已缓存的 mlx-community/whisper-large-v3-turbo 进行中文高精度转写。
用法:
  ~/.local/share/video-transcribe-venv/bin/python3 transcribe_worker.py <audio_wav_path> <output_json_path> [initial_prompt]
"""
import glob
import json
import os
import sys
import time
from pathlib import Path

import mlx_whisper


def find_local_model() -> str:
    patterns = [
        os.path.expanduser("~/.cache/huggingface/hub/models--mlx-community--whisper-large-v3-turbo/snapshots/*"),
        os.path.expanduser("~/.cache/huggingface/hub/models--mlx-community--whisper-*/snapshots/*"),
    ]
    for pat in patterns:
        matches = sorted(glob.glob(pat))
        if matches:
            return matches[-1]
    return "mlx-community/whisper-large-v3-turbo"


def main():
    if len(sys.argv) < 3:
        print("Usage: transcribe_worker.py <audio_path> <output_json> [initial_prompt]", file=sys.stderr)
        sys.exit(2)

    audio_path = sys.argv[1]
    output_json = Path(sys.argv[2])
    initial_prompt = sys.argv[3] if len(sys.argv) > 3 and sys.argv[3].strip() else (
        "这是一段中文口播观点表达录音，请使用简体中文和自然标点。"
        "常见词：张有宽，AI 自媒体，Skill，Agent，Codex，Claude Code，SOP，选题，口播，流量。"
    )

    model_path = find_local_model()
    started_at = time.time()

    result = mlx_whisper.transcribe(
        audio_path,
        path_or_hf_repo=model_path,
        language="zh",
        word_timestamps=False,
        verbose=False,
        condition_on_previous_text=False,
        initial_prompt=initial_prompt,
    )

    segments = []
    for idx, seg in enumerate(result.get("segments", [])):
        text = (seg.get("text") or "").strip()
        if not text:
            continue
        segments.append({
            "id": idx,
            "start": round(float(seg.get("start", 0.0)), 2),
            "end": round(float(seg.get("end", 0.0)), 2),
            "text": text,
        })

    full_text = "\n".join(s["text"] for s in segments) if segments else (result.get("text") or "").strip()
    payload = {
        "model": os.path.basename(os.path.dirname(os.path.dirname(model_path))) if os.path.isdir(model_path) else model_path,
        "elapsed_seconds": round(time.time() - started_at, 2),
        "text": full_text,
        "segments": segments,
    }

    tmp = output_json.with_suffix(".tmp")
    tmp.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
    tmp.replace(output_json)
    print(json.dumps({"ok": True, "segments": len(segments), "elapsed": payload["elapsed_seconds"]}, ensure_ascii=False))


if __name__ == "__main__":
    main()
