import unittest

from library_table import as_roblox


class LibraryTableTests(unittest.TestCase):
    def test_vectors_roblox_knows_are_constants(self):
        self.assertEqual(as_roblox(b"return -Vector3.yAxis, Vector3.zero"), b"return -Vector3.new(0, 1, 0), Vector3.new(0, 0, 0)")
        for other in (b"Vector3.zeros", b"MyVector3.one", b"Vector3.new(1, 2, 3)", b"Vector2.zero"):
            self.assertEqual(as_roblox(other), other)


if __name__ == "__main__":
    unittest.main()
