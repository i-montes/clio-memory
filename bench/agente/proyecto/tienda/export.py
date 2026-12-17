"""Exportaciones CSV para el ERP del cliente."""

import csv


def export_productos(productos, path):
    """Escribe id, nombre y stock de cada producto."""
    with open(path, "w", newline="", encoding="utf-8") as f:
        w = csv.writer(f, delimiter=";")
        w.writerow(["id", "nombre", "stock"])
        for p in productos:
            w.writerow([p["id"], p["nombre"], p["stock"]])
