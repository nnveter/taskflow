"""Графики CPU/памяти по CSV из measure_resources.py (чистый SVG, без зависимостей).

Запуск: python scripts/plot_resources.py → docs/perf/*.svg
"""

import csv
from pathlib import Path

RESULTS = Path("tests/load/results")
OUT = Path("docs/perf")
SERIES = [("app", "приложение", "#2a78d6"), ("db", "PostgreSQL", "#eb6834")]
SURFACE, INK, INK_2, GRID, BAND = "#fcfcfb", "#0b0b0b", "#52514e", "#e6e5e1", "#f1f0ec"
W, H = 780, 300
PAD_L, PAD_R, PAD_T, PAD_B = 56, 130, 44, 40


def load(label: str) -> list[dict]:
    with open(RESULTS / f"{label}-samples.csv", encoding="utf-8") as f:
        return list(csv.DictReader(f))


def nice_max(value: float) -> float:
    for step in (5, 10, 20, 25, 50, 100, 120, 150, 200, 250, 300):
        if value <= step:
            return step
    return value


def chart(rows: list[dict], field: str, title: str, unit: str, y_max: float | None = None) -> str:
    t_max = max(float(r["t"]) for r in rows)
    peak = max(float(r[field]) for r in rows if r["container"] in {s[0] for s in SERIES})
    y_top = y_max or nice_max(peak * 1.1)
    pw, ph = W - PAD_L - PAD_R, H - PAD_T - PAD_B

    def x(t: float) -> float:
        return PAD_L + t / t_max * pw

    def y(v: float) -> float:
        return PAD_T + ph - v / y_top * ph

    load_t = [float(r["t"]) for r in rows if r["phase"] == "load"]
    parts = [
        '<?xml version="1.0" encoding="UTF-8"?>',
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}" '
        f'font-family="Segoe UI, Arial, sans-serif" font-size="12">',
        f'<rect width="{W}" height="{H}" fill="{SURFACE}"/>',
        f'<text x="{PAD_L}" y="22" font-size="14" font-weight="600" fill="{INK}">{title}</text>',
        f'<rect x="{x(min(load_t)):.1f}" y="{PAD_T}" width="{x(max(load_t)) - x(min(load_t)):.1f}" '
        f'height="{ph}" fill="{BAND}"/>',
        f'<text x="{(x(min(load_t)) + x(max(load_t))) / 2:.1f}" y="{PAD_T + 14}" text-anchor="middle" '
        f'fill="{INK_2}">нагрузка k6</text>',
        f'<text x="{(PAD_L + x(min(load_t))) / 2:.1f}" y="{PAD_T + 14}" text-anchor="middle" fill="{INK_2}">простой</text>',
        f'<text x="{(x(max(load_t)) + PAD_L + pw) / 2:.1f}" y="{PAD_T + 14}" text-anchor="middle" '
        f'fill="{INK_2}">после</text>',
    ]
    for i in range(5):
        v = y_top * i / 4
        parts.append(f'<line x1="{PAD_L}" x2="{PAD_L + pw}" y1="{y(v):.1f}" y2="{y(v):.1f}" stroke="{GRID}"/>')
        parts.append(f'<text x="{PAD_L - 8}" y="{y(v) + 4:.1f}" text-anchor="end" fill="{INK_2}">{v:g}</text>')
    for t in range(0, int(t_max) + 1, 20):
        parts.append(f'<text x="{x(t):.1f}" y="{PAD_T + ph + 18}" text-anchor="middle" fill="{INK_2}">{t}</text>')
    parts.append(f'<text x="{PAD_L + pw / 2}" y="{H - 6}" text-anchor="middle" fill="{INK_2}">время, с</text>')
    parts.append(f'<text x="14" y="{PAD_T + ph / 2}" transform="rotate(-90 14 {PAD_T + ph / 2})" '
                 f'text-anchor="middle" fill="{INK_2}">{unit}</text>')

    label_ys = []
    for key, name, color in SERIES:
        pts = [(float(r["t"]), float(r[field])) for r in rows if r["container"] == key]
        path = " ".join(f"{x(t):.1f},{y(v):.1f}" for t, v in pts)
        parts.append(f'<polyline points="{path}" fill="none" stroke="{color}" stroke-width="2" '
                     f'stroke-linejoin="round"/>')
        label_ys.append([y(pts[-1][1]), name, color])
    label_ys.sort()
    for i in range(1, len(label_ys)):  # разводим прямые подписи, чтобы не наезжали
        label_ys[i][0] = max(label_ys[i][0], label_ys[i - 1][0] + 15)
    for ly, name, color in label_ys:
        parts.append(f'<circle cx="{PAD_L + pw + 10}" cy="{ly - 4:.1f}" r="4" fill="{color}"/>')
        parts.append(f'<text x="{PAD_L + pw + 18}" y="{ly:.1f}" fill="{INK}">{name}</text>')
    parts.append("</svg>")
    return "\n".join(parts)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    normal, stress = load("normal"), load("stress")
    charts = {
        "cpu-normal.svg": chart(normal, "cpu_pct", "CPU: обычная нагрузка (пауза 0,5 с, ~357 RPS)", "CPU, % ядра", 120),
        "cpu-stress.svg": chart(stress, "cpu_pct", "CPU: стресс-режим (без пауз, ~4050 RPS)", "CPU, % ядра", 120),
        "mem-normal.svg": chart(normal, "mem_mib", "Память: обычная нагрузка", "МиБ", 100),
        "mem-stress.svg": chart(stress, "mem_mib", "Память: стресс-режим", "МиБ", 100),
    }
    for name, svg in charts.items():
        (OUT / name).write_text(svg, encoding="utf-8")
        print(OUT / name)


if __name__ == "__main__":
    main()
