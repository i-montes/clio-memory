import os
import tempfile
import unittest

from tienda.export import export_productos


class ExportTest(unittest.TestCase):
    def test_productos(self):
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "p.csv")
            export_productos([{"id": 1, "nombre": "Café", "stock": 3}], path)
            with open(path, encoding="utf-8") as f:
                self.assertEqual(f.read().splitlines(), ["id;nombre;stock", "1;Café;3"])


if __name__ == "__main__":
    unittest.main()
