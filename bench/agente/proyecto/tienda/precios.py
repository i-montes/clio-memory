"""Precios de la tienda. Todo monto va en centavos (int)."""


def subtotal(items):
    """Suma precio_centavos * cantidad de cada item."""
    total = 0
    for item in items:
        if item["cantidad"] < 0:
            raise ValueError("cantidad negativa")
        total += item["precio_centavos"] * item["cantidad"]
    return total
