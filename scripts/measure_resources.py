"""Замер CPU и памяти контейнеров TaskFlow: простой → нагрузка k6 → восстановление.

Запуск (из каталога taskflow/, стек поднят):
    python scripts/measure_resources.py [метка] [THINK_TIME]
    метка — префикс файлов (по умолчанию normal), THINK_TIME — пауза k6 между итерациями (0.5).
Результаты: tests/load/results/<метка>-samples.csv, <метка>-k6-summary.json, <метка>-k6-stdout.txt.
"""

import csv
import sys
import subprocess
import threading
import time
from pathlib import Path

CONTAINERS = ["taskflow-app-1", "taskflow-db-1", "taskflow-nginx-1"]
IDLE_SECONDS = 60
RECOVERY_SECONDS = 30
OUT_DIR = Path("tests/load/results")
UNITS = {"B": 1 / 2**20, "KiB": 1 / 1024, "MiB": 1, "GiB": 1024}


def to_mib(value: str) -> float:
    for unit in sorted(UNITS, key=len, reverse=True):
        if value.endswith(unit):
            return float(value[: -len(unit)]) * UNITS[unit]
    raise ValueError(f"неизвестная единица: {value}")


def sample_loop(phase: dict, stop: threading.Event, rows: list, t0: float) -> None:
    fmt = "{{.Name}},{{.CPUPerc}},{{.MemUsage}}"
    while not stop.is_set():
        out = subprocess.run(
            ["docker", "stats", "--no-stream", "--format", fmt, *CONTAINERS],
            capture_output=True, text=True, check=True,
        ).stdout
        ts = round(time.monotonic() - t0, 1)
        for line in out.strip().splitlines():
            name, cpu, mem = line.split(",")
            rows.append({
                "t": ts, "phase": phase["name"], "container": name.removeprefix("taskflow-").removesuffix("-1"),
                "cpu_pct": float(cpu.rstrip("%")), "mem_mib": round(to_mib(mem.split(" / ")[0]), 2),
            })


def run_k6(label: str, think_time: str) -> None:
    load_dir = Path("tests/load").resolve()
    cmd = [
        "docker", "run", "--rm", "--network", "taskflow_frontend", "-v", f"{load_dir}:/scripts",
        "grafana/k6", "run", "-e", f"THINK_TIME={think_time}",
        "--summary-export", f"/scripts/results/{label}-k6-summary.json", "/scripts/k6-api.js",
    ]
    with open(OUT_DIR / f"{label}-k6-stdout.txt", "w", encoding="utf-8") as f:
        subprocess.run(cmd, stdout=f, stderr=subprocess.STDOUT, check=False)


def main() -> None:
    label = sys.argv[1] if len(sys.argv) > 1 else "normal"
    think_time = sys.argv[2] if len(sys.argv) > 2 else "0.5"
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    rows: list = []
    phase = {"name": "idle"}
    stop = threading.Event()
    t0 = time.monotonic()
    sampler = threading.Thread(target=sample_loop, args=(phase, stop, rows, t0))
    sampler.start()

    print(f"простой {IDLE_SECONDS} с…")
    time.sleep(IDLE_SECONDS)
    phase["name"] = "load"
    print("нагрузка k6…")
    run_k6(label, think_time)
    phase["name"] = "recovery"
    print(f"восстановление {RECOVERY_SECONDS} с…")
    time.sleep(RECOVERY_SECONDS)
    stop.set()
    sampler.join()

    with open(OUT_DIR / f"{label}-samples.csv", "w", newline="", encoding="utf-8") as f:
        writer = csv.DictWriter(f, fieldnames=["t", "phase", "container", "cpu_pct", "mem_mib"])
        writer.writeheader()
        writer.writerows(rows)
    print(f"сэмплов: {len(rows)} -> {OUT_DIR / f'{label}-samples.csv'}")


if __name__ == "__main__":
    main()
