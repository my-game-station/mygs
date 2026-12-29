"""The Android copies of the MyGS fonts are the fonts of assets/fonts but for their line height."""
import struct
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
FONTS = REPO / "assets/fonts/res/font"
ANDROID = REPO / "apps/android/ui-common/src/main/res/font"


def tables(path):
    data = path.read_bytes()
    entries = (struct.unpack(">4sLLL", data[12 + 16 * i:28 + 16 * i]) for i in range(struct.unpack(">H", data[4:6])[0]))
    return {tag.decode(): data[start:start + size] for tag, _, start, size in entries}


class AndroidFonts(unittest.TestCase):
    def test_only_the_line_height_differs(self):
        copies = sorted(ANDROID.glob("mygs_*.ttf"))
        self.assertTrue(copies)
        for path in copies:
            with self.subTest(path.name):
                ours, theirs = tables(FONTS / path.name), tables(path)
                self.assertEqual(ours.keys(), theirs.keys())
                # head holds the file's checksum.
                self.assertLessEqual({tag for tag in ours if ours[tag] != theirs[tag]}, {"hhea", "OS/2", "head"})
                em = struct.unpack(">H", theirs["head"][18:20])[0]
                line = struct.unpack(">3h", theirs["hhea"][4:10])
                self.assertEqual(line, (round(0.9277 * em), -round(0.2441 * em), 0))
                self.assertEqual(struct.unpack(">3h", theirs["OS/2"][68:74]), line)


if __name__ == "__main__":
    unittest.main()
