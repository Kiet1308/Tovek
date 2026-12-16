"""Create a real dangling output entry on unprivileged Windows hosts too."""
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from bytecode_roundtrip import output_entry


def dangling_output(link):
    try:
        link.symlink_to(link.with_suffix(".absent"))
    except OSError as error:
        if os.name != "nt" or error.winerror != 1314:
            raise
        # Windows can deny symlink creation without Developer Mode. A
        # directory junction with a removed target exercises the same
        # absent-target case and is not covered by Path.is_symlink().
        import _winapi
        with tempfile.TemporaryDirectory(dir=link.parent) as target:
            _winapi.CreateJunction(target, str(link))


class OutputArtifacts(unittest.TestCase):
    def test_fixture_is_a_dangling_entry(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "expected.luau"
            dangling_output(path)
            self.assertTrue(os.path.lexists(path))
            self.assertFalse(path.exists())
            self.assertIsNotNone(output_entry(path))

    def test_inaccessible_output_does_not_count_as_absent(self):
        with patch.object(Path, "lstat", side_effect=PermissionError):
            with self.assertRaises(PermissionError):
                output_entry(Path("refused.luau"))


if __name__ == "__main__":
    unittest.main()
