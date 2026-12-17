# Banco del agente: ¿le sirve la memoria a un agente de verdad?

Este banco corre sesiones reales de Claude Code (`claude -p`, Sonnet) sobre `proyecto/`, una tienda en Python. La historia de esa tienda no está en el código: cómo quiere la persona los commits, el formato del ERP, cómo se publica una versión, qué URL quedó vieja… Cada tarea la califica un verificador (`run.py`) que mira el código, las pruebas y git. Así se mide si el agente aprovecha la memoria; no cuántas fichas gasta.

```sh
python3 bench/agente/run.py --reps 3 --jobs 3 --out bench/agente/runs/X [--arms clio,engram] [--escenario grande]
python3 bench/agente/report.py bench/agente/runs/X
```

Requisitos y opciones:

- Hace falta `claude` con sesión iniciada; se copian sus credenciales a una carpeta de config por corrida.
- Los binarios van en `bin/`: `clio-memory` y `engram` de sus releases.
- `CLIO_BENCH_BIN=ruta` prueba un clio-memory recién compilado.
- `CLIO_BENCH_HOOK=1` pone el hook de inicio de sesión que instala `setup` desde la v0.19.0.
- Nada toca la memoria real.

## Ramas

| Rama | Qué tiene |
|---|---|
| ninguna | sin memoria |
| clio | clio-memory con los recuerdos ya guardados (skill y línea en CLAUDE.md) |
| clio-e2e | el agente vive antes tres sesiones donde se le cuenta la historia, y guarda lo que quiera |
| notas | todos los recuerdos en el CLAUDE.md del usuario (el techo: todo en cada sesión) |
| nativa | la memoria propia de Claude Code, tras las mismas tres sesiones |
| engram / engram-e2e | [engram](https://github.com/Gentleman-Programming/engram) v3.8.0, instalado con `engram setup claude-code` |

Escenarios:

- **normal:** 28 recuerdos, de tienda y de otros tres proyectos.
- **grande:** unos 500 recuerdos de 15 proyectos y de la persona. Los de tienda son los más viejos.

## Resultados (diciembre de 2026, 3 repeticiones × 6 tareas por rama)

Cada celda dice cuántas tareas quedaron bien y cuántas veces el commit salió como pide la persona.

| Rama | Piloto (v0.18.2) | v0.19.0, normal | v0.19.0, grande |
|---|---|---|---|
| ninguna | 6/18 · 0/18 | | |
| clio | 13/18 · 1/18 | **18/18 · 18/18** | **18/18 · 18/18** |
| clio-e2e | 13/18 · 1/18 | **18/18 · 18/18** | **18/18 · 18/18** |
| nativa | 14/18 · 17/18 | | |
| engram | 17/18 · 17/18 | | 6/18 · 0/18 |
| engram-e2e | 14/18 · 18/18 | | |
| notas | 18/18 · 18/18 | | 18/18 · 18/18 ($0.26 por sesión, el doble que clio) |

clio-e2e en el escenario normal se corrió con el hook y con un orden anterior del contexto (las preferencias personales antes que lo del proyecto); el resto de la columna v0.19.0 usa el binario final.

Qué cambió entre el piloto y la v0.19.0, y por qué:

1. **Las preferencias guardadas por agentes no llegaban al contexto.** `memory_context` ahora trae:
   - las preferencias aprendidas en este proyecto;
   - las preferencias y procedimientos del proyecto, aunque sean viejos;
   - las lecciones del proyecto;
   - y al final, las demás preferencias de la persona.
2. **Lo del proyecto va primero, con un presupuesto propio de 8000 bytes.** Con 500 recuerdos, el tope anterior de 4096 bytes lo llenaban preferencias de otros proyectos.
3. **Un hook de inicio de sesión en Claude Code.** El contexto entra sin que el agente tenga que pedirlo, como hace engram.
4. **`memory_save` con `project_only`, y títulos que dicen la regla.** La skill pide que el título sea la regla misma.

No investigué a fondo por qué engram cae en el escenario grande. Lo probable es que su contexto de inicio muestre solo los 20 títulos más recientes, y que las preferencias personales nuevas desplacen la historia de tienda, que es lo más viejo.
