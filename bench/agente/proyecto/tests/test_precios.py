import unittest

from tienda.precios import subtotal


class SubtotalTest(unittest.TestCase):
    def test_suma(self):
        items = [{"precio_centavos": 1000, "cantidad": 2}, {"precio_centavos": 250, "cantidad": 1}]
        self.assertEqual(subtotal(items), 2250)

    def test_negativa(self):
        with self.assertRaises(ValueError):
            subtotal([{"precio_centavos": 1, "cantidad": -1}])


if __name__ == "__main__":
    unittest.main()
