import unittest

from package_release import display_name


class ReleaseNameTests(unittest.TestCase):
    def test_every_tag_scheme_has_the_name_the_binaries_print(self):
        names = {'v2-v0.1': 'V2 v0.1', 'v2.1': 'V2.1', 'v2.7.1': 'V2.7.1', 'v3-beta': 'V3 Beta',
                 'v3.0': 'V3', 'v3.0.0': 'V3', 'v3.0.1': 'V3.0.1', 'v3.1': 'V3.1', 'v3.10': 'V3.10'}
        self.assertEqual({tag: display_name(tag) for tag in names}, names)
        for tag in ('v3', 'v3.', 'v3-rc', 'v4.0', '3.0', 'v3.0-beta', 'v3-v0.1'):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                display_name(tag)


if __name__ == '__main__':
    unittest.main()
