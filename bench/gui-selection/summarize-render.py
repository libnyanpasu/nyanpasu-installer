"""Summarize the renderer benchmark (results/render-*.jsonl, results/sandbox-render/) into the
tables of docs/benchmark/gui-report.md §11. Cells are "median / P90"."""

import json
from collections import defaultdict
from pathlib import Path

from summarize import fmt

ROOT = Path(__file__).resolve().parent
RESULTS = ROOT / "results"
ORDER = ["software", "femtovg", "femtovg-wgpu", "skia", "skia-opengl", "skia-software", "vello", "comp", "comp-hardware",
         "wpf", "wpf-160", "wpf-fd"]


def load(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(l) for l in path.read_text(encoding="utf-8-sig").splitlines() if l.strip()]


def groups(records: list[dict], tag: str) -> dict[str, list[dict]]:
    out = defaultdict(list)
    for r in records:
        if r.get("tag") == tag:
            out[r["label"]].append(r)
    return dict(sorted(out.items(), key=lambda kv: ORDER.index(kv[0]) if kv[0] in ORDER else 99))


def column(rs: list[dict], get) -> list[float]:
    values = []
    for r in rs:
        try:
            v = get(r)
        except (KeyError, TypeError):
            continue
        if v is not None:
            values.append(v)
    return values


def host(prefix: str = "render") -> None:
    records = load(RESULTS / f"{prefix}-animated.jsonl") + load(RESULTS / f"{prefix}-static.jsonl")
    if not records:
        return
    print(f"### Host ({prefix}): first frame and memory (animated, after 2 s)\n")
    print("| renderer | n | T_show ms | T_frame ms | working set MiB | private MiB | startup CPU ms |")
    print("| --- | ---: | ---: | ---: | ---: | ---: | ---: |")
    for label, rs in groups(records, "animated").items():
        ok = [r for r in rs if r.get("t_frame_ms") is not None]
        print(
            f"| {label} | {len(ok)}/{len(rs)} | {fmt(column(ok, lambda r: r['t_show_ms']))}"
            f" | {fmt(column(ok, lambda r: r['t_frame_ms']))}"
            f" | {fmt(column(ok, lambda r: r['memory']['working_set_mib']), 1)}"
            f" | {fmt(column(ok, lambda r: r['memory']['private_mib']), 1)}"
            f" | {fmt(column(ok, lambda r: r['cpu_ms']))} |"
        )
    print(f"\n### Host ({prefix}): 10 s window, animated vs static\n")
    print("| renderer | CPU % animated | CPU % static | GPU 3D % animated | GPU 3D % static"
          " | dedicated MiB | shared MiB | private MiB after |")
    print("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
    animated, still = groups(records, "animated"), groups(records, "static")
    for label, rs in animated.items():
        st = still.get(label, [])
        cpu = lambda r: r["measured"]["cpu_ms"] / r["measured"]["window_ms"] * 100
        gpu = lambda r: r["measured"]["gpu"]["engine_3d_pct"]
        print(
            f"| {label} | {fmt(column(rs, cpu), 1)} | {fmt(column(st, cpu), 1)}"
            f" | {fmt(column(rs, gpu), 1)} | {fmt(column(st, gpu), 1)}"
            f" | {fmt(column(rs, lambda r: r['measured']['gpu']['dedicated_mib']), 1)}"
            f" | {fmt(column(rs, lambda r: r['measured']['gpu']['shared_mib']), 1)}"
            f" | {fmt(column(rs, lambda r: r['measured']['memory']['private_mib']), 1)} |"
        )


def sandbox(directory: str = "sandbox-render") -> None:
    records = load(RESULTS / directory / "render-sandbox.jsonl")
    if not records:
        return
    print(f"\n### Sandbox ({directory})\n")
    print("| renderer | vGPU | first T_frame | warm T_frame | CPU % animated (warm) | private MiB (warm) |")
    print("| --- | --- | ---: | ---: | ---: | ---: |")
    for vgpu in ("vgpu", "novgpu"):
        first, warm = groups(records, f"{vgpu}-first"), groups(records, f"{vgpu}-warm")
        for label in sorted(set(first) | set(warm), key=lambda l: ORDER.index(l) if l in ORDER else 99):
            f, w = first.get(label, []), warm.get(label, [])
            frames = column(f, lambda r: r["t_frame_ms"])
            cpu = lambda r: r["measured"]["cpu_ms"] / r["measured"]["window_ms"] * 100
            print(
                f"| {label} | {'on' if vgpu == 'vgpu' else 'off'}"
                f" | {fmt(frames)} ({len(frames)}/{len(f)})"
                f" | {fmt(column(w, lambda r: r['t_frame_ms']))}"
                f" | {fmt(column(w, cpu), 1)}"
                f" | {fmt(column(w, lambda r: r['memory']['private_mib']), 1)} |"
            )


if __name__ == "__main__":
    host()
    host("render-patched")
    sandbox()
    sandbox("sandbox-render-patched")
