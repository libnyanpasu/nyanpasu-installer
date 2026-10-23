"""Summarize results/*.jsonl into the tables used by the report."""

import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path

RESULTS = Path(__file__).resolve().parent / "results"
ORDER = ["win32", "slint", "iced", "iced-soft", "reactor", "reactor-pruned"]


def load(name: str) -> list[dict]:
    path = RESULTS / name
    if not path.exists():
        return []
    return [json.loads(l) for l in path.read_text(encoding="utf-8-sig").splitlines() if l.strip()]


def pct(values: list[float], q: float) -> float:
    values = sorted(values)
    return values[min(len(values) - 1, max(0, round(q * (len(values) - 1))))]


def fmt(values: list[float], digits: int = 0) -> str:
    if not values:
        return "—"
    return f"{statistics.median(values):.{digits}f} / {pct(values, 0.9):.{digits}f}"


def by_label(records: list[dict], tag_prefix: str | None = None) -> dict[str, list[dict]]:
    groups = defaultdict(list)
    for r in records:
        if tag_prefix is None or r.get("tag", "").startswith(tag_prefix):
            groups[r["label"]].append(r)
    return dict(sorted(groups.items(), key=lambda kv: ORDER.index(kv[0]) if kv[0] in ORDER else 99))


def start_table(name: str, title: str, tag_prefix: str | None = None) -> None:
    groups = by_label(load(name), tag_prefix)
    if not groups:
        return
    print(f"\n### {title} ({name}{' ' + tag_prefix if tag_prefix else ''})")
    print("| 方案 | n | 失败 | T_show 中位/P90 ms | T_frame 中位/P90 ms | 工作集 MiB | 私有 MiB | 启动 CPU ms |")
    print("| --- | --: | --: | --: | --: | --: | --: | --: |")
    for label, rs in groups.items():
        ok = [r for r in rs if r.get("t_frame_ms") is not None]
        print(
            f"| {label} | {len(rs)} | {len(rs) - len(ok)} | {fmt([r['t_show_ms'] for r in ok if r.get('t_show_ms')])}"
            f" | {fmt([r['t_frame_ms'] for r in ok])}"
            f" | {fmt([r['memory']['working_set_mib'] for r in ok], 1)}"
            f" | {fmt([r['memory']['private_mib'] for r in ok], 1)}"
            f" | {fmt([r['cpu_ms'] for r in ok])} |"
        )


def main() -> None:
    start_table("warm.jsonl", "热启动")
    start_table("warm-screen.jsonl", "热启动（屏幕探针，含系统动画）")
    start_table("cold.jsonl", "冷启动")
    for tag in ("sandbox-vgpu-first", "sandbox-vgpu-warm", "sandbox-novgpu-first", "sandbox-novgpu-warm"):
        start_table("sandbox/sandbox.jsonl", "Sandbox", tag)

    progress = by_label(load("progress.jsonl"))
    if progress:
        print("\n### 进度页（64 MiB @ 32 MiB/s）")
        print("| 方案 | n | 成功 | 峰值工作集 MiB | 峰值私有 MiB | 进程 CPU ms | 首帧到退出 ms |")
        print("| --- | --: | --: | --: | --: | --: | --: |")
        for label, rs in progress.items():
            ok = [r for r in rs if r.get("exit_code") == 0 and r.get("files") == 200]
            print(
                f"| {label} | {len(rs)} | {len(ok)} | {fmt([r['peak_working_set_mib'] for r in rs], 1)}"
                f" | {fmt([r['peak_private_mib'] for r in rs], 1)} | {fmt([r['cpu_ms'] for r in rs])}"
                f" | {fmt([r['frame_to_exit_ms'] for r in rs])} |"
            )

    for name, tag in (("handoff.jsonl", None), ("sandbox/sandbox.jsonl", "sandbox")):
        handoff = {
            k: [r for r in v if "handoff" in r.get("tag", "")]
            for k, v in by_label(load(name), tag).items()
        }
        handoff = {k: v for k, v in handoff.items() if v}
        if handoff:
            print(f"\n### 更新交接 ({name})")
            print("| 方案 | n | 成功 | 交接→安装器首帧 ms | 交接→新版启动 ms | 应用退出→新版启动 ms | 等待期响应 ms | 重启进程提权 |")
            print("| --- | --: | --: | --: | --: | --: | --: | --- |")
            for label, rs in handoff.items():
                ok = [r for r in rs if r.get("success")]
                print(
                    f"| {label} | {len(rs)} | {len(ok)} | {fmt([r['spawn_to_frame_ms'] for r in ok if r.get('spawn_to_frame_ms')])}"
                    f" | {fmt([r['spawn_to_relaunch_ms'] for r in ok])} | {fmt([r['app_exit_to_relaunch_ms'] for r in ok])}"
                    f" | {fmt([r['wait_responsive_ms'] for r in ok if r.get('wait_responsive_ms') is not None], 1)}"
                    f" | {sorted({str(r.get('relaunched_elevated')) for r in rs})} |"
                )

    runas = [r for r in load("sandbox/sandbox.jsonl") if "runas" in r.get("tag", "")]
    if runas:
        print("\n### runas（Sandbox）")
        for r in runas:
            print(r)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
