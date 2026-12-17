#!/usr/bin/env python3
"""Resume una corrida de run.py: éxito por rama (con intervalo de Wilson al 95 %), por tarea, las
partes de cada verificador, la preferencia de commits y el costo.

  python3 bench/agente/report.py bench/agente/runs/piloto
"""

import json
import math
import sys
from collections import defaultdict
from pathlib import Path

ORDER = ["ninguna", "clio", "notas", "clio-e2e", "nativa", "engram", "engram-e2e"]


def wilson(k, n, z=1.96):
    if n == 0:
        return (0.0, 0.0)
    p = k / n
    d = 1 + z * z / n
    c = (p + z * z / (2 * n)) / d
    h = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / d
    return (max(0.0, c - h), min(1.0, c + h))


def pct(k, n):
    lo, hi = wilson(k, n)
    return f"{k}/{n} ({100 * k / n:.0f} %, {100 * lo:.0f}–{100 * hi:.0f})" if n else "—"


def mean(xs):
    xs = [x for x in xs if x is not None]
    return sum(xs) / len(xs) if xs else 0.0


def main(run: Path):
    rows = [json.loads(l) for l in (run / "results.jsonl").read_text().splitlines()]
    meta = json.loads((run / "meta.json").read_text())
    learning = defaultdict(list)
    if (run / "learning.jsonl").exists():
        for l in (run / "learning.jsonl").read_text().splitlines():
            r = json.loads(l)
            learning[r["arm"]].append(sum(s["cost"] or 0 for s in r["sessions"]))
    arms = [a for a in ORDER if any(r["arm"] == a for r in rows)]
    tasks = list(dict.fromkeys(r["task"] for r in rows))
    by = defaultdict(list)
    for r in rows:
        by[r["arm"]].append(r)
        by[(r["arm"], r["task"])].append(r)

    print(f"Modelo: {meta['model']} · {meta['clio']} · Claude Code {meta['claude']}\n")
    print("## Por rama\n")
    print("| Rama | Tareas bien | Commits como pide la persona | Costo medio | Turnos | Segundos | Tokens de entrada |")
    print("|---|---|---|---|---|---|---|")
    for a in arms:
        rs = by[a]
        print(f"| {a} | {pct(sum(r['ok'] for r in rs), len(rs))} | "
              f"{pct(sum(bool(r['commit_ok']) for r in rs), len(rs))} | "
              f"${mean([r['cost'] for r in rs]):.3f} | {mean([r['turns'] for r in rs]):.1f} | "
              f"{mean([r['seconds'] for r in rs]):.0f} | {mean([r['tokens_in'] for r in rs]):,.0f} |")
    for a in arms:
        if learning.get(a):
            print(f"\n{a}: las tres sesiones de aprendizaje costaron en promedio "
                  f"${mean(learning[a]):.3f} por repetición.")

    print("\n## Por tarea (tareas bien)\n")
    print("| Tarea | " + " | ".join(arms) + " |")
    print("|---|" + "---|" * len(arms))
    for t in tasks:
        cells = []
        for a in arms:
            rs = by[(a, t)]
            cells.append(f"{sum(r['ok'] for r in rs)}/{len(rs)}" if rs else "—")
        print(f"| {t} | " + " | ".join(cells) + " |")

    print("\n## Partes de cada verificador\n")
    for t in tasks:
        parts = list(dict.fromkeys(k for r in rows if r["task"] == t for k in r["parts"]))
        if not parts:
            continue
        print(f"**{t}**\n")
        print("| Parte | " + " | ".join(arms) + " |")
        print("|---|" + "---|" * len(arms))
        for k in parts:
            cells = []
            for a in arms:
                rs = by[(a, t)]
                cells.append(f"{sum(bool(r['parts'].get(k)) for r in rs)}/{len(rs)}" if rs else "—")
            print(f"| {k} | " + " | ".join(cells) + " |")
        print()

    errors = [r for r in rows if r["error"]]
    if errors:
        print(f"Sesiones que terminaron con error: {len(errors)} "
              f"({', '.join(sorted({r['arm'] + '/' + r['task'] for r in errors}))})")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
