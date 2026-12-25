import hashlib
import io
import pathlib
import tempfile
import unittest
import zipfile

from library_table import as_roblox, notices, sources


def packed(vendor, files):
    """An archive as a manifest names it, loaded already."""
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as archive:
        for name, text in files.items():
            archive.writestr(name, text)
    digest = hashlib.sha256(data.getvalue()).hexdigest()
    (vendor / f"{digest[:16]}.zip").write_bytes(data.getvalue())
    return {"url": "https://example.invalid/", "sha256": digest}


class LibraryTableTests(unittest.TestCase):
    def test_vectors_roblox_knows_are_constants(self):
        self.assertEqual(as_roblox(b"return -Vector3.yAxis, Vector3.zero"), b"return -Vector3.new(0, 1, 0), Vector3.new(0, 0, 0)")
        for other in (b"Vector3.zeros", b"MyVector3.one", b"Vector3.new(1, 2, 3)", b"Vector2.zero"):
            self.assertEqual(as_roblox(other), other)

    def test_a_package_has_an_archive_of_its_own_and_no_tests(self):
        with tempfile.TemporaryDirectory() as directory:
            vendor = pathlib.Path(directory)
            shared = packed(vendor, {"Packages/Shelf/init.lua": "return 1"})
            own = packed(vendor, {"src/init.luau": "return 2", "src/init.spec.luau": "", "src/__tests__/a.luau": "", "LICENSE": ""})
            entry = {"lineage": "me/shelf", "license": {"spdx": "MIT"}}
            found = list(sources({"archive": shared, "sources": [], "repositories": [
                {"name": "Shelf", "version": "1.0", "production_root": "Packages/Shelf", **entry},
                {"name": "shelf", "version": "2.0", "production_root": "src", "archive": own, **entry},
            ]}, vendor))
            self.assertEqual([(library, path.read_text()) for library, path in found],
                             [("Shelf 1.0 (me/shelf, MIT)", "return 1"), ("shelf 2.0 (me/shelf, MIT)", "return 2")])

    def test_the_folder_of_the_sources_may_be_a_relative_one(self):
        here = pathlib.Path.cwd()
        with tempfile.TemporaryDirectory(dir=here) as directory:
            archive = packed(pathlib.Path(directory), {"src/init.luau": "return 1"})
            shelf = {"name": "Shelf", "lineage": "me/shelf", "license": {"spdx": "MIT"}, "production_root": "src", "archive": archive}
            found = sources({"sources": [], "repositories": [shelf]}, pathlib.Path(directory).relative_to(here))
            self.assertEqual([library for library, _ in found], ["Shelf (me/shelf, MIT)"])

    def test_a_module_of_another_library_has_its_own_home_and_licence(self):
        with tempfile.TemporaryDirectory() as directory:
            vendor = pathlib.Path(directory)
            archive = packed(vendor, {"src/init.luau": "return 1", "src/Signal.luau": "return 2"})
            signal = {"name": "Signal", "lineage": "them/signal", "paths": ["src/Signal.luau"],
                      "license": {"spdx": "Zlib", "copyright": ["Copyright (c) 2025 Them"]}}
            shelf = {"name": "Shelf", "version": "1.0", "lineage": "me/shelf", "production_root": "src", "archive": archive,
                     "license": {"spdx": "MIT", "copyright": ["Copyright (c) 2026 Me"]}, "carried": [signal]}
            manifest = {"sources": [], "repositories": [shelf]}
            self.assertEqual([library for library, _ in sources(manifest, vendor)],
                             ["Signal in Shelf 1.0 (them/signal, Zlib)", "Shelf 1.0 (me/shelf, MIT)"])
            text = notices([manifest], None, "\n## MIT\n\nfree\n\n## Zlib\n\nas well\n")
            self.assertIn("| Shelf 1.0 | Copyright (c) 2026 Me | MIT |\n"
                          "| Signal in Shelf 1.0 | Copyright (c) 2025 Them | Zlib |\n", text)
            signal["paths"] = ["src/Signals.luau"]
            with self.assertRaisesRegex(ValueError, "no sources: Signal in Shelf"):
                list(sources(manifest, vendor))

    def test_every_licence_needs_its_text(self):
        manifest = {"repositories": [{"name": "Shelf", "lineage": "me/shelf",
                                      "license": {"spdx": "MIT AND Zlib", "copyright": ["Copyright (c) 2026 Me"]}}]}
        text = notices([manifest], None, "\n## MIT\n\nfree\n\n## Zlib\n\nas well\n")
        self.assertIn("| Shelf | Copyright (c) 2026 Me | MIT AND Zlib |\n\n## MIT\n", text)
        with self.assertRaisesRegex(ValueError, "no text of Zlib"):
            notices([manifest], None, "\n## MIT\n\nfree\n")


if __name__ == "__main__":
    unittest.main()
