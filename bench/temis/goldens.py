"""Goldens for the Rust port of Temis' Decider: what Temis' own Python code does, case by case.

    $T/.venv/bin/python -I bench/temis/goldens.py --temis $T --model $M --out tests/fixtures/temis_goldens.json

$T is the temis repo (with its venv), $M a folder with config.json, tokenizer.json and decisor.int8.onnx
at the pinned revision. Per case it records the rendered state, the token ids, the option positions, the
logits and the probabilities of every question, and the whole API response; a refusal records the
exception type. Rust reads this fixture in `src/temis_local/tests.rs` and in the gated model tests.
"""

import argparse
import hashlib
import json
import os
import sys
from pathlib import Path

REV = "23fd289bc372ca24d676257194d1924013a2809a"
PIN = {  # the pinned files of HF imontes/temis
    "decisor.int8.onnx": "8fc29cb129100f8fc6e7e43a4998bbdb84dc45e961ff728f8be65ad7ba32dfe1",
    "tokenizer.json": "86c1dfbab59efebe083ddf7dfcec3c869f8315f3e6102c3bb7335f65fca7356f",
    "config.json": "86f89f1587082dd34cb8bef92e4b1477a58cbb284fc6dabe389ad5083d7486cb",
}

ap = argparse.ArgumentParser()
ap.add_argument("--temis", required=True)
ap.add_argument("--model", required=True)
ap.add_argument("--out", required=True)
args = ap.parse_args()

for name, want in PIN.items():
    got = hashlib.sha256((Path(args.model) / name).read_bytes()).hexdigest()
    if got != want:
        sys.exit(f"{name}: sha256 {got} is not the pinned {want}")

sys.path.insert(0, args.temis)
os.environ["TEMIS_TOKEN"] = "x" * 24
os.environ["TEMIS_MODEL_DIR"] = args.model
os.environ["TEMIS_THREADS"] = "4"

import numpy as np  # noqa: E402
import onnxruntime  # noqa: E402
import tokenizers  # noqa: E402
from fastapi import Response  # noqa: E402
from pydantic import Field  # noqa: E402

import temis.api as api  # noqa: E402
from temis.schema import parse_questions, render_state  # noqa: E402
from temis.templates import TEMPLATES  # noqa: E402


class NoCap(api.DecideRequest):
    """The request without the 20-question cap of the HTTP API (Clio's Decider has none)."""
    questions: dict[str, api.Question] = Field(min_length=1)


d = api.MODEL.decider


def run_case(name, body):
    case = {"name": name, "body": body}
    if isinstance(body.get("state"), (str, dict, list)):
        case["state_text"] = render_state(body["state"])  # also for refusals
    try:
        req = NoCap(**body)
        if "context" in body:
            case["context_text"] = api._context(req.context)  # what api.py hands to the encoder
        qs = parse_questions({k: q.model_dump(exclude_none=True) for k, q in req.questions.items()})
        st = render_state(req.state)
        ctx = api._context(req.context)
        out = []
        if req.model in api.MODEL.aliases:
            # encoded before the model runs, so a failure in the encoder or ORT still leaves the positions
            for q in qs:
                e = d.encoder.encode(q, st, ctx, max_len=2048 if ctx else d.long_max_len)
                out.append({"qid": q.qid, "ids": e.ids, "opt_pos": e.opt_pos})
            case["questions"] = out
        response = api.decide(req, Response())
        for o, q, lg in zip(out, qs, d.logits(qs, st, ctx)):
            o["logits"] = [float(x) for x in lg]
            o["probs"] = [float(x) for x in d.probabilities(q, lg)]
        case["response"] = response
    except Exception as e:  # noqa: BLE001 - the type is the golden
        case["error"] = type(e).__name__
    return case


def sort_keys(v):
    if isinstance(v, dict):
        return {k: sort_keys(v[k]) for k in sorted(v)}
    if isinstance(v, list):
        return [sort_keys(x) for x in v]
    return v


def sort_criteria(questions):
    out = {}
    for qid, q in questions.items():
        q = dict(q)
        if q["type"] == "choice":
            q["criteria"] = {k: q["criteria"][k] for k in sorted(q["criteria"])}
        out[qid] = q
    return out


def noul(text="El texto habla de una persona concreta."):
    return {"type": "noul", "instructions": text}


def choice(n, desc="d"):
    return {"type": "choice", "instructions": "¿Cuál aplica?",
            "criteria": {f"o{i}": desc for i in range(n)}}


cases = []

# the first 2 cases of each family of cliolike.jsonl, in file order
seen, first_guard = {}, None
for line in open(Path(args.temis) / "data" / "cliolike.jsonl", encoding="utf-8"):
    c = json.loads(line)
    if first_guard is None and c["family"] == "memory_guard":
        first_guard = c
    if seen.get(c["family"], 0) < 2:
        seen[c["family"]] = seen.get(c["family"], 0) + 1
        cases.append((f"{c['family']} {c['id']}", {"state": c["state"], "questions": c["questions"]}))

for t in TEMPLATES:
    cases.append((f"template {t['name']}", {"state": t["state"], "questions": t["questions"]}))

guard = {"state": first_guard["state"], "questions": first_guard["questions"]}
cases += [
    ("written_keys", guard),
    ("sorted_keys", {"state": sort_keys(guard["state"]), "questions": sort_criteria(guard["questions"])}),
    ("python_spellings", {"state": {
        "tainted_session": False, "ratio": 0.5, "uno": 1.0, "n": 7, "nada": None, "big": 1e20, "small": 1e-5,
        "lista": [1, "dos", True, None, 2.5, {"a": "b'c"}, [1, 2]], "vacia": [],
        "objs": [{"x_y": 1}, {"x_y": 2}], "sub_a": {"hoja_b": "v"}, "empty": {}},
        "questions": {"q": noul()}}),
    ("long_state", {"state": ("ñandú é 漢字 🙂 " * 4000)[:45000], "questions": {"q": noul()}}),
    ("string_json_state", {"state": '  {"b": 1, "a": "x"}  ', "questions": {"q": noul()}}),
    ("string_bad_json", {"state": "{not json", "questions": {"q": noul()}}),
    ("special_tokens", {"state": "hola <|reserved_token_1|> <s> </s> <pad> adiós", "questions": {"q": noul()}}),
    ("score_dict", {"state": {"texto": "El servicio fue aceptable."}, "questions": {"q": {
        "type": "score", "instructions": "¿Qué tan bueno fue el servicio?",
        "criteria": {"2": "alto", "0": "bajo", "1": "medio"}}}}),
    ("noul_criteria", {"state": {"texto": "Ana vive en Bogotá."}, "questions": {"q": {
        "type": "noul", "instructions": "El texto dice dónde vive Ana.",
        "criteria": {"FALSE": "no lo es", "True": "sí lo es"}}}}),
    ("context_list", {"state": {"texto": "Ana vive en Bogotá."}, "context": ["uno", "dos"],
                      "questions": {"q": noul()}}),
    ("context_string", {"state": {"texto": "Ana vive en Bogotá."}, "context": "Ana se mudó a Medellín en 2025.",
                        "questions": {"q": noul()}}),
    # 9000 chars: api._context cuts it at 8000
    ("context_long", {"state": {"texto": "Ana vive en Bogotá."},
                      "context": ("Ana se mudó a Medellín ñandú 漢字 🙂. " * 300)[:9000],
                      "questions": {"q": noul()}}),
    # long state and context together: the 2048-token budget is shared between them
    ("context_long_state", {"state": ("ñandú é 漢字 🙂 " * 4000)[:45000],
                            "context": ("Ana se mudó a Medellín en 2025. " * 60)[:1900],
                            "questions": {"q": noul(), "r": choice(3)}}),
    ("many_questions", {"state": {"nota": "Ana es enfermera en el Hospital San Ignacio de Bogotá."},
                        "questions": {f"q{i}": noul(f"La nota {i} menciona un lugar de trabajo.")
                                      for i in range(25)}}),
    # refusals
    ("too_many_options", {"state": "x", "questions": {"q": choice(13)}}),
    ("one_option", {"state": "x", "questions": {"q": choice(1)}}),
    ("empty_instructions", {"state": "x", "questions": {"q": noul("   ")}}),
    ("unknown_model", {"model": "temis-9.9.9", "state": "x", "questions": {"q": noul()}}),
    ("criteria_not_text", {"state": "x", "questions": {"q": {
        "type": "choice", "instructions": "¿Cuál?", "criteria": {"a": 1, "b": 2}}}}),
    ("unknown_type", {"state": "x", "questions": {"q": {"type": "rank", "instructions": "¿Cuál?"}}}),
    ("state_number", {"state": 5, "questions": {"q": noul()}}),
    # 12 options of 120 words: the markers of the last ones fall past the 1024 tokens
    ("cut_markers", {"state": "x", "questions": {"q": {
        "type": "choice",
        "instructions": " ".join(["Elige la opción que mejor describa lo que ocurre en el caso"] * 11),
        "criteria": {f"o{i}": " ".join(f"palabra{i}x{j}" for j in range(120)) for i in range(12)}}}}),
]

results = [run_case(n, b) for n, b in cases]
cfg = d.config
fixture = {
    "model": api.MODEL.id,
    "rev": REV,
    "versions": {"onnxruntime": onnxruntime.__version__, "tokenizers": tokenizers.__version__,
                 "numpy": np.__version__},
    "config": {k: cfg.get(k) for k in
               ("name", "semver", "max_len", "long_max_len", "temperatures", "temperatures_accuracy")},
    "cases": results,
}
with open(args.out, "w", encoding="utf-8") as f:
    json.dump(fixture, f, ensure_ascii=False, separators=(",", ":"))
    f.write("\n")
for c in results:
    print(c["name"][:60].ljust(60), c.get("error", "ok"), len(c.get("questions", [])))
