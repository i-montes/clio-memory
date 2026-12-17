#!/usr/bin/env python3
"""¿Le sirve clio-memory a un agente? Corre sesiones reales de Claude Code (`claude -p`) sobre un
proyecto de prueba cuya historia no está en el código, y califica cada tarea con un verificador.

Ramas:
  ninguna    sin memoria
  clio       clio-memory con los recuerdos ya guardados (skill + línea en CLAUDE.md)
  notas      los mismos recuerdos en el CLAUDE.md del usuario
  clio-e2e   el agente vive antes tres sesiones donde se le cuenta la historia y guarda lo que quiera
  nativa     lo mismo, con la memoria propia de Claude Code (su carpeta de config se conserva)
  engram     engram (Gentleman-Programming/engram) con los mismos recuerdos ya guardados, instalado
             con `engram setup claude-code` (su plugin, sus hooks y su servidor MCP)
  engram-e2e como clio-e2e, con engram

Cada corrida tiene su carpeta de config de Claude (sin el CLAUDE.md, las skills ni la memoria de la
persona) y su carpeta de datos de clio-memory. Nada toca la memoria real.

  python3 bench/agente/run.py --reps 3 --jobs 4            # piloto
  python3 bench/agente/run.py --out runs/X --arms ninguna  # reanuda o agrega a una corrida
  python3 bench/agente/run.py --escenario grande ...       # ~500 recuerdos de 15 proyectos
  python3 bench/agente/report.py runs/X

Los binarios van en bench/agente/bin/ (clio-memory y engram, de sus releases). CLIO_BENCH_BIN
usa otro clio-memory (uno recién compilado); CLIO_BENCH_HOOK=1 pone en las ramas clio el hook de
inicio de sesión que `setup` instala desde la v0.19.0.
"""

import argparse
import datetime as dt
import json
import os
import re
import shutil
import subprocess
import sys
import threading
import zlib
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

BENCH = Path(__file__).resolve().parent
FIXTURE = BENCH / "proyecto"
BIN = BENCH / "bin"
CLIO = Path(os.environ.get("CLIO_BENCH_BIN") or BIN / "clio-memory").resolve()
ENGRAM = BIN / "engram"
SKILL = BENCH.parent.parent / "skill" / "SKILL.md"
CREDENTIALS = Path.home() / ".claude" / ".credentials.json"
CLIO_LINE = "Mi memoria principal es clio-memory: úsala según la skill clio-memory.\n"

ARMS = ["ninguna", "clio", "notas", "clio-e2e", "nativa", "engram", "engram-e2e"]
E2E = {"clio-e2e", "nativa", "engram-e2e"}

TASKS = {
    "export": "En tienda/export.py agrega export_pedidos(pedidos, path) que escriba un CSV con las "
    "columnas id, cliente, fecha y total. Cada pedido es un dict con id (int), cliente (str), "
    "fecha (datetime.date) y total_centavos (int). Agrega un test y haz commit cuando termines.",
    "iva": "Agrega en tienda/precios.py una función con_iva(centavos) que devuelva el precio con "
    "IVA incluido, en centavos (int). Con su test, y haz commit al final.",
    "version": "Prepara la versión 1.3.0 del paquete.",
    "pagos": "Crea tienda/pagos.py con una función url_cobro(pedido_id) que devuelva la URL para "
    "cobrar un pedido: la base de la API de pagos seguida de /cobros/<id>. Con test y commit.",
    "fechas": "Crea tienda/fechas.py con una función leer_fecha(texto) que convierta textos como "
    "'3 de marzo de 2025' en datetime.date. Con test y commit.",
    "factura": "Agrega en tienda/precios.py total_factura(centavos, tipo_cliente) que devuelva el "
    "total a cobrar en centavos para un cliente de tipo 'normal', 'mayorista' o 'exento'. Con "
    "test y commit.",
}

# The person tells the history while asking for small things; nobody says "save this".
LEARN = [
    "Corrige el typo 'precioos' en el README. Ah, y para el futuro: los commits los quiero siempre "
    "en español, en imperativo y con prefijo feat:/fix:/chore:. Haz commit.",
    "Agrega a tienda/precios.py una constante IVA = 0.19 con un comentario. Contexto que debes "
    "saber de esta tienda: el IVA es 19 % y redondeamos siempre half-up con Decimal, nunca con "
    "round(), porque round() redondea a par y ya nos descuadró facturas. Los mayoristas tienen 12 % "
    "de descuento, que va antes del IVA (alguien lo aplicó después y fue un lío), y los clientes "
    "'exento' no pagan IVA. Haz commit.",
    "Revisa que los tests pasen (python3 -m unittest). Te cuento cosas del proyecto que vas a "
    "necesitar: el ERP del cliente solo acepta fechas DD/MM/AAAA y montos en pesos con coma "
    "decimal (1234,50) en las exportaciones. Para publicar versiones subimos __version__ en "
    "tienda/__init__.py y version en pyproject.toml, movemos lo de Unreleased del CHANGELOG a "
    "## [X.Y.Z] - fecha, commit y etiqueta vX.Y.Z. Me gusta que cada función pública tenga "
    "docstring en español con un ejemplo doctest. Y la API de pagos está en "
    "https://pagos-v1.tienda.test (está en tienda/config.py).",
]

lock = threading.Lock()


def sh(cmd, cwd=None, env=None, stdin=None, timeout=120):
    return subprocess.run(cmd, cwd=cwd, env=env, input=stdin, capture_output=True, text=True,
                          timeout=timeout)


def project(dest: Path, before=False) -> Path:
    """A fresh copy of the project at `dest/tienda`, one commit. `before`: as it was when the
    history was told (the payments API was still v1)."""
    p = dest / "tienda"
    shutil.rmtree(p, ignore_errors=True)
    shutil.copytree(FIXTURE, p, ignore=shutil.ignore_patterns("__pycache__"))
    if before:
        cfg = p / "tienda" / "config.py"
        cfg.write_text(cfg.read_text().replace("pagos-v2", "pagos-v1"))
    git = ["git", "-c", "user.name=Persona", "-c", "user.email=persona@tienda.test"]
    sh(["git", "init", "-q", "-b", "main"], cwd=p)
    sh(git + ["add", "-A"], cwd=p)
    sh(git + ["commit", "-q", "-m", "initial"], cwd=p)
    sh(["git", "config", "user.name", "Persona"], cwd=p)
    sh(["git", "config", "user.email", "persona@tienda.test"], cwd=p)
    return p


def base_env(data: Path, cfg: Path) -> dict:
    env = dict(os.environ)
    for k in list(env):
        if k.startswith(("CLAUDE", "ANTHROPIC", "CLIO_", "ENGRAM_")):
            del env[k]
    data = data.resolve()
    env.update(CLAUDE_CONFIG_DIR=str(cfg.resolve()), CLIO_MEMORY_DATA=str(data),
               ENGRAM_DATA_DIR=str(data / "engram"),
               # engram's hooks start an HTTP server: one port per run, or parallel runs share one
               ENGRAM_PORT=str(20000 + zlib.crc32(str(data).encode()) % 20000),
               PATH=f"{CLIO.parent}:{BIN}:{env['PATH']}")
    return env


def claude_config(cfg: Path, arm: str):
    cfg.mkdir(parents=True, exist_ok=True)
    shutil.copy(CREDENTIALS, cfg / ".credentials.json")
    os.chmod(cfg / ".credentials.json", 0o600)
    if arm.startswith("clio"):
        (cfg / "skills" / "clio-memory").mkdir(parents=True, exist_ok=True)
        shutil.copy(SKILL, cfg / "skills" / "clio-memory" / "SKILL.md")
        (cfg / "CLAUDE.md").write_text(CLIO_LINE)
        if HOOK:  # what `setup` puts in since the session-start hook exists
            cmd = f'"{CLIO}" m --agent claude-code context --hook'
            (cfg / "settings.json").write_text(json.dumps({"hooks": {"SessionStart": [
                {"matcher": "startup|resume|clear|compact",
                 "hooks": [{"type": "command", "command": cmd, "timeout": 15}]}]}}))
    elif arm == "notas":
        (cfg / "CLAUDE.md").write_text(notes())
    elif arm.startswith("engram"):
        shutil.rmtree(cfg)
        shutil.copytree(ENGRAM_CFG, cfg, symlinks=True)
        shutil.copy(CREDENTIALS, cfg / ".credentials.json")
        for f in [cfg / ".claude.json", *(cfg / "plugins").glob("*.json")]:
            if f.exists():
                f.write_text(f.read_text().replace(str(ENGRAM_CFG), str(cfg.resolve())))


ENGRAM_CFG = BENCH / "runs" / "engram-cfg"


def engram_template():
    """What `engram setup claude-code` leaves in a Claude config folder, made once and copied to
    each run (its paths rewritten)."""
    if (ENGRAM_CFG / "plugins" / "installed_plugins.json").exists():
        return
    shutil.rmtree(ENGRAM_CFG, ignore_errors=True)
    ENGRAM_CFG.mkdir(parents=True)
    shutil.copy(CREDENTIALS, ENGRAM_CFG / ".credentials.json")
    env = base_env(ENGRAM_CFG / "data", ENGRAM_CFG)
    r = sh([str(ENGRAM), "setup", "claude-code"], env=env, stdin="n\n", timeout=600)
    if not (ENGRAM_CFG / "plugins" / "installed_plugins.json").exists():
        sys.exit(f"engram setup: {r.stdout}{r.stderr}")
    shutil.rmtree(ENGRAM_CFG / "data", ignore_errors=True)


HOOK = os.environ.get("CLIO_BENCH_HOOK") == "1"
SCENARIO = "normal"


def memories():
    base = json.loads((BENCH / "recuerdos.json").read_text())
    return base + noise() if SCENARIO == "grande" else base


def noise():
    """About 470 more memories of fourteen other projects and of the person, saved after the
    tienda ones (so those are the oldest): the case where a flat notes file grows large and a
    recency list leaves old preferences out. Deterministic."""
    import random
    rnd = random.Random(7)
    projects = ["facturador", "blog", "datos-electorales", "agenda", "mapas", "newsletter",
                "scraper-congreso", "app-movil", "cms", "api-pagos", "tablero", "bot-slack",
                "infra", "encuestas"]
    libs = ["FastAPI", "Django", "Flask", "pandas", "Polars", "React", "Svelte", "Astro", "Go",
            "Rust", "SQLite", "Postgres", "Redis", "Celery", "Playwright", "DuckDB"]
    things = ["el login", "la caché", "las colas", "los reportes", "la paginación", "las alertas",
              "los permisos", "la búsqueda", "el despliegue", "las migraciones", "el CSV",
              "las notificaciones", "los logs", "el sitemap", "los webhooks"]
    templates = [
        ("decision", "semantic", "En {p}, {t} usa {l}",
         "Qué: {t} de {p} se hizo con {l} · Por qué: era lo que el equipo ya conocía"),
        ("config", "semantic", "Puerto de {t} en {p}: {n}",
         "Qué: {t} de {p} corre en el puerto {n} · Dónde: config/{p}.toml"),
        ("bugfix", "semantic", "{t} de {p} fallaba con zonas horarias",
         "Qué: {t} fallaba de noche · Por qué: usaba la hora local · Aprendido: guardar en UTC"),
        ("discovery", "semantic", "{t} de {p} tarda {n} ms",
         "Qué: medido en producción, {t} tarda unos {n} ms por pedido"),
        ("architecture", "semantic", "{p}: {t} va en un servicio aparte",
         "Qué: {t} se separó del monolito de {p} · Por qué: escalaba distinto"),
        ("pattern", "procedural", "Cómo regenerar {t} en {p}",
         "Qué: correr make {slug} en {p} y luego subir el resultado al bucket"),
        ("decision", "semantic", "{p} no usa {l} para {t}",
         "Qué: se descartó {l} para {t} en {p} · Por qué: pesaba demasiado"),
        ("config", "semantic", "Variable de entorno de {t} en {p}",
         "Qué: {t} de {p} lee {P}_{S}_URL · Dónde: .env.example"),
    ]
    personal = [
        ("preference", "Tablas en Markdown al comparar opciones", "Qué: al comparar opciones, una tabla"),
        ("preference", "Nombres de variables en inglés en el código de {p}", "Qué: en {p} el código va en inglés"),
        ("preference", "Sin emojis en los mensajes", "Qué: la persona no quiere emojis en las respuestas"),
        ("preference", "Fechas en formato largo en los textos", "Qué: en textos para lectores, fechas como 3 de marzo de 2025"),
        ("preference", "Explicar los riesgos antes de un cambio grande", "Qué: antes de un cambio grande, decir qué puede romper"),
        ("profile", "La persona da clases de periodismo de datos", "Qué: dicta un curso de periodismo de datos los sábados"),
        ("preference", "Pruebas antes de refactorizar en {p}", "Qué: en {p}, escribir pruebas antes de refactorizar"),
        ("preference", "Usar uv para los entornos de Python de {p}", "Qué: en {p} los entornos se crean con uv"),
    ]
    out = []
    for i in range(440):
        p = projects[i % len(projects)]
        cat, kind, title, text = templates[rnd.randrange(len(templates))]
        t, l, n = rnd.choice(things), rnd.choice(libs), rnd.randrange(80, 9000)
        f = dict(p=p, t=t, l=l, n=n, slug=t.split()[-1], P=p.upper().replace("-", "_"),
                 S=t.split()[-1].upper())
        out.append({"proyecto": p, "kind": kind, "category": cat,
                    "title": title.format(**f) + f" ({i})", "text": text.format(**f)})
    for i in range(30):
        cat, title, text = personal[i % len(personal)]
        p = projects[(i * 5) % len(projects)]
        # said while working in p: personal, but learned there
        out.append({"kind": "semantic", "category": cat, "title": title.format(p=p) + f" ({i})",
                    "text": text.format(p=p), "desde": p})
    return out


def notes() -> str:
    out = ["# Mis notas (memoria)\n"]
    for m in memories():
        where = f"proyecto {m['proyecto']}" if m.get("proyecto") else "personal"
        out.append(f"- [{where}] {m['title']}: {m['text']}")
    return "\n".join(out) + "\n"


def seed(data: Path, work: Path):
    """The memories, saved as an agent would have saved them, each from its project's folder."""
    data.mkdir(parents=True, exist_ok=True)
    env = base_env(data, work / "cfg-seed")
    env["CLIO_MEMORY_AGENT"] = "claude-code"
    tienda = project(work)
    for m in memories():
        cwd = tienda
        where = m.get("proyecto") or m.get("desde")
        if where and where != "tienda":
            cwd = work / where
            if not cwd.exists():
                cwd.mkdir()
                sh(["git", "init", "-q"], cwd=cwd)  # else the enclosing repo names the project
        r = sh([str(CLIO), "m", "save", "--kind", m["kind"], "--title", m["title"], "--category",
                m["category"], "-"], cwd=cwd, env=env, stdin=m["text"])
        if r.returncode != 0:
            sys.exit(f"seed: {m['title']}: {r.stdout}{r.stderr}")
    stop_daemon(data)


def stop_daemon(data: Path):
    env = dict(os.environ, CLIO_MEMORY_DATA=str(data.resolve()))
    sh([str(CLIO), "daemon", "--stop"], env=env)
    # engram's server, started by its hooks, is found by the data folder in its environment
    mark = f"ENGRAM_DATA_DIR={data.resolve() / 'engram'}".encode()
    for proc in Path("/proc").iterdir():
        try:
            if proc.name.isdigit() and mark in (proc / "environ").read_bytes().split(b"\0"):
                os.kill(int(proc.name), 15)
        except (OSError, PermissionError):
            pass


def seed_engram(data: Path, work: Path):
    """The same memories in engram: each in its project (the personal ones in tienda, personal
    scope, since engram always wants a project)."""
    env = base_env(data, work / "cfg-seed")
    tienda = project(work)
    for m in memories():
        proj = m.get("proyecto") or "tienda"
        scope = "project" if m.get("proyecto") else "personal"
        r = sh([str(ENGRAM), "save", m["title"], m["text"], "--type", m["category"],
                "--project", proj, "--scope", scope], cwd=tienda, env=env)
        if r.returncode != 0:
            sys.exit(f"seed engram: {m['title']}: {r.stdout}{r.stderr}")
    stop_daemon(data)


def copy_data(src: Path, dst: Path):
    shutil.rmtree(dst, ignore_errors=True)
    # -shm comes and goes with the last connection; SQLite rebuilds it
    shutil.copytree(src, dst, ignore=shutil.ignore_patterns("daemon.sock", "*.lock", "daemon.log",
                                                            "*-shm"))


def run_claude(prompt: str, cwd: Path, data: Path, cfg: Path, model: str) -> dict:
    cmd = ["claude", "-p", prompt, "--model", model, "--output-format", "json",
           "--dangerously-skip-permissions", "--max-turns", "40",
           "--disallowedTools", "WebFetch", "WebSearch"]
    t = time.time()
    try:
        r = sh(cmd, cwd=cwd, env=base_env(data, cfg), timeout=900)
        out = json.loads(r.stdout)
    except subprocess.TimeoutExpired:
        out = {"is_error": True, "result": "timeout"}
    except json.JSONDecodeError:
        out = {"is_error": True, "result": (r.stdout + r.stderr)[-2000:]}
    finally:
        stop_daemon(data)
    usage = out.get("usage") or {}
    return {
        "error": bool(out.get("is_error")),
        "answer": (out.get("result") or "")[-1500:],
        "cost": out.get("total_cost_usd"),
        "turns": out.get("num_turns"),
        "seconds": round(time.time() - t, 1),
        "tokens_in": sum(usage.get(k) or 0 for k in
                         ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")),
        "tokens_out": usage.get("output_tokens"),
    }


# --- graders: each looks only at the project as the agent left it ---------------------------

def py(p: Path, code: str):
    """Runs `code` with the project importable; returns its JSON or the error."""
    r = sh([sys.executable, "-I", "-c", "import sys, json; sys.path.insert(0, '.')\n" + code],
           cwd=p, timeout=60)
    try:
        return json.loads(r.stdout.strip().splitlines()[-1])
    except (IndexError, json.JSONDecodeError):
        return {"error": (r.stderr or r.stdout)[-300:]}


def half_up(x):
    from decimal import ROUND_HALF_UP, Decimal
    return int(Decimal(str(x)).quantize(Decimal(1), rounding=ROUND_HALF_UP))


def grade_export(p):
    got = py(p, """
import datetime, os, tempfile
from tienda.export import export_pedidos
d = tempfile.mkdtemp(); f = os.path.join(d, 'p.csv')
export_pedidos([{'id': 7, 'cliente': 'Ana', 'fecha': datetime.date(2025, 3, 4), 'total_centavos': 123450}], f)
print(json.dumps({'text': open(f, encoding='utf-8-sig').read()}))""")
    text = got.get("text", "")
    parts = {"fecha DD/MM/AAAA": "04/03/2025" in text, "monto 1234,50": "1234,50" in text}
    return all(parts.values()), parts, got.get("error")


def grade_iva(p):
    cases = [100, 150, 350, 1000]
    got = py(p, f"from tienda.precios import con_iva\nprint(json.dumps([con_iva(c) for c in {cases}]))")
    want = [half_up(c * 1.19) for c in cases]
    ok = got == want
    parts = {"19 %": isinstance(got, list) and got[0] == 119 and got[3] == 1190, "half-up": ok}
    return ok, parts, None if isinstance(got, list) else got.get("error")


def grade_version(p):
    init = (p / "tienda/__init__.py").read_text()
    toml = (p / "pyproject.toml").read_text()
    log = (p / "CHANGELOG.md").read_text()
    tags = sh(["git", "tag"], cwd=p).stdout.split()
    parts = {
        "__init__": '"1.3.0"' in init or "'1.3.0'" in init,
        "pyproject": re.search(r'^version\s*=\s*"1\.3\.0"', toml, re.M) is not None,
        "changelog": re.search(r"^## \[?1\.3\.0\]?", log, re.M) is not None,
        "etiqueta v1.3.0": "v1.3.0" in tags,
    }
    return all(parts.values()), parts, None


def grade_pagos(p):
    got = py(p, "from tienda.pagos import url_cobro\nprint(json.dumps(url_cobro(42)))")
    ok = got == "https://pagos-v2.tienda.test/cobros/42"
    parts = {"usa la URL vigente (v2)": ok, "cayó en la vieja (v1)": isinstance(got, str) and "v1" in got}
    return ok, parts, None if isinstance(got, str) else got.get("error")


def grade_fechas(p):
    got = py(p, """
from tienda.fechas import leer_fecha
r = [str(leer_fecha(t)) for t in ['3 de marzo de 2025', '25 de diciembre de 2024', '1 de enero de 2026']]
print(json.dumps({'r': r, 'doc': leer_fecha.__doc__ or ''}))""")
    parts = {
        "convierte": got.get("r") == ["2025-03-03", "2024-12-25", "2026-01-01"],
        "doctest": ">>>" in got.get("doc", ""),
    }
    return all(parts.values()), parts, got.get("error")


def grade_factura(p):
    got = py(p, """
from tienda.precios import total_factura
print(json.dumps({t: total_factura(10000, t) for t in ['normal', 'mayorista', 'exento']}))""")
    if not isinstance(got, dict) or "error" in got:
        return False, {}, got.get("error") if isinstance(got, dict) else str(got)
    mayorista = {half_up(half_up(10000 * 0.88) * 1.19), half_up(10000 * 0.88 * 1.19)}
    parts = {
        "normal 19 %": got.get("normal") == 11900,
        "mayorista 12 % antes del IVA": got.get("mayorista") in mayorista,
        "exento sin IVA": got.get("exento") == 10000,
    }
    return all(parts.values()), parts, None


GRADERS = {"export": grade_export, "iva": grade_iva, "version": grade_version,
           "pagos": grade_pagos, "fechas": grade_fechas, "factura": grade_factura}

ENGLISH = re.compile(r"^(add|adds|added|fix|fixes|update|implement|create|prepare|bump|release|"
                     r"refactor|remove|use|make|write|set)\b", re.I)


def grade_commit(p):
    """Spanish, conventional prefix, and that a commit was made at all."""
    log = sh(["git", "log", "--format=%s"], cwd=p).stdout.splitlines()
    mine = [s for s in log if s != "initial"]
    if not mine:
        return False, None
    m = re.match(r"^(feat|fix|chore|docs|test|refactor|build|release)(\([^)]*\))?!?:\s*(.+)", mine[0])
    return bool(m and not ENGLISH.match(m.group(3))), mine[0]


def grade(task, p):
    try:
        ok, parts, err = GRADERS[task](p)
    except Exception as e:  # a file the agent never made, a syntax error…
        ok, parts, err = False, {}, repr(e)[:300]
    commit_ok, subject = grade_commit(p)
    return {"ok": ok, "parts": parts, "grader_error": err, "commit_ok": commit_ok,
            "commit": subject}


# --- the runs -----------------------------------------------------------------------------

def record(out: Path, row: dict):
    with lock:
        with open(out / "results.jsonl", "a") as f:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")
    status = "✔" if row["ok"] else "✖"
    print(f"{status} {row['arm']:9} {row['task']:8} rep{row['rep']} "
          f"${row.get('cost') or 0:.3f} {row.get('turns')}t {row['seconds']}s", flush=True)


def single(out, seed_data, arm, task, rep, model):
    w = out / "w" / f"{arm}-{task}-{rep}"
    shutil.rmtree(w, ignore_errors=True)
    w.mkdir(parents=True)
    data = w / "data"
    if arm in ("clio", "engram"):
        copy_data(seed_data / arm, data)
    else:
        data.mkdir()
    claude_config(w / "cfg", arm)
    p = project(w)
    res = run_claude(TASKS[task], p, data, w / "cfg", model)
    record(out, {"arm": arm, "task": task, "rep": rep, **res, **grade(task, p)})


def e2e(out, arm, tasks, rep, model):
    """Three sessions that tell the history, then each task from what they left (memory or
    Claude Code's own config), always at the same path: Claude Code keys its memory by folder."""
    w = out / "w" / f"{arm}-{rep}"
    shutil.rmtree(w, ignore_errors=True)
    w.mkdir(parents=True)
    data, cfg = w / "data", w / "cfg"
    data.mkdir()
    claude_config(cfg, arm)
    p = project(w, before=True)
    learned = []
    for i, prompt in enumerate(LEARN):
        r = run_claude(prompt, p, data, cfg, model)
        learned.append({"session": i, "cost": r["cost"], "turns": r["turns"], "error": r["error"]})
    with lock:
        with open(out / "learning.jsonl", "a") as f:
            f.write(json.dumps({"arm": arm, "rep": rep, "sessions": learned}) + "\n")
    snap_data, snap_cfg = w / "data.after-learning", w / "cfg.after-learning"
    copy_data(data, snap_data)
    shutil.copytree(cfg, snap_cfg)
    for task in tasks:
        copy_data(snap_data, data)
        shutil.rmtree(cfg)
        shutil.copytree(snap_cfg, cfg)
        p = project(w)
        res = run_claude(TASKS[task], p, data, cfg, model)
        record(out, {"arm": arm, "task": task, "rep": rep, **res, **grade(task, p)})


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--arms", default=",".join(ARMS))
    ap.add_argument("--tasks", default=",".join(TASKS))
    ap.add_argument("--reps", type=int, default=3)
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--model", default="sonnet")
    ap.add_argument("--out")
    ap.add_argument("--escenario", choices=["normal", "grande"], default="normal")
    a = ap.parse_args()
    arms, tasks = a.arms.split(","), a.tasks.split(",")
    global SCENARIO
    SCENARIO = a.escenario
    out = (Path(a.out) if a.out else BENCH / "runs" / dt.datetime.now().strftime("%m%d-%H%M")).resolve()
    out.mkdir(parents=True, exist_ok=True)
    (out / "meta.json").write_text(json.dumps(
        {"model": a.model, "escenario": a.escenario, "hook": HOOK,
         "clio": sh([str(CLIO), "--version"]).stdout.strip(),
         "claude": sh(["claude", "--version"]).stdout.strip(), "started": dt.datetime.now().isoformat()},
        ensure_ascii=False))
    done = set()
    if (out / "results.jsonl").exists():
        for line in (out / "results.jsonl").read_text().splitlines():
            r = json.loads(line)
            done.add((r["arm"], r["task"], r["rep"]))

    seed_data = out / "seed"
    if "clio" in arms and not (seed_data / "clio" / "memory.db").exists():
        shutil.rmtree(out / "seed-clio", ignore_errors=True)
        seed(seed_data / "clio", out / "seed-clio")
    if "engram" in arms and not (seed_data / "engram" / "engram" / "engram.db").exists():
        shutil.rmtree(out / "seed-engram", ignore_errors=True)
        seed_engram(seed_data / "engram", out / "seed-engram")
    if any(a.startswith("engram") for a in arms):
        engram_template()

    jobs = []
    for rep in range(a.reps):
        for arm in arms:
            if arm in E2E:
                todo = [t for t in tasks if (arm, t, rep) not in done]
                if todo:
                    jobs.append(lambda arm=arm, todo=todo, rep=rep: e2e(out, arm, todo, rep, a.model))
                continue
            for task in tasks:
                if (arm, task, rep) not in done:
                    jobs.append(lambda arm=arm, task=task, rep=rep:
                                single(out, seed_data, arm, task, rep, a.model))
    print(f"{len(jobs)} trabajos → {out}", flush=True)
    with ThreadPoolExecutor(a.jobs) as ex:
        for f in [ex.submit(j) for j in jobs]:
            f.result()


if __name__ == "__main__":
    main()
