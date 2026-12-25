"""Hardware regression for the compositor's 10-bit export and encoder path.

Set MYGS_TEST_GAMESCOPE_BINARY and MYGS_TEST_GPU_BENCH to matching built binaries.
Set MYGS_BENCH_GPU=1 for NVIDIA DMA-BUF, or MYGS_BENCH_VAAPI to a VA render node.
Requires the capture worker in the build directory next to the examples directory.
"""
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
LAYER = ROOT / "mss/vulkan-layer"


def expected_pixel(frame):
    # The probe writes R=7n+301, G=3n+5, B=n as 10-bit PQ code values.
    r, g, b = (((7 * frame + 301) % 1024) / 1023, ((3 * frame + 5) % 1024) / 1023, frame / 1023)
    y = 0.2627 * r + 0.6780 * g + 0.0593 * b
    return 64 + 876 * y, 512 + 448 * (b - y) / 0.9407, 512 + 448 * (r - y) / 0.7373


@unittest.skipUnless(os.getenv("MYGS_TEST_GPU_BENCH") and os.getenv("MYGS_TEST_GAMESCOPE_BINARY"),
                     "requires private HDR compositor, capture worker and hardware encoder")
class HdrCaptureTests(unittest.TestCase):
    def test_scaled_and_native_resolution_pq_survive_capture_and_hevc(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            probe = path / "probe"
            stream = path / "video.h265"
            subprocess.run(["cc", "-O1", "-o", probe, LAYER / "tests/probe.c", "-I", LAYER / "vendor",
                            "-lvulkan", "-lm", "-lxcb"], check=True)
            env = {**os.environ, "MYGS_BENCH_HDR": "1", "MYGS_BENCH_DUMP": str(stream)}
            # Start at 640x360. The same surface resizes to 4K after 90 presents.
            subprocess.run([env["MYGS_TEST_GPU_BENCH"], "3", probe, "2000", "90", "3840", "2160", "hdr10", "8000"],
                           env=env, check=True, timeout=30)
            metadata = json.loads(subprocess.check_output(
                ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_streams", "-of", "json", stream]
            ))["streams"][0]
            self.assertEqual((metadata["width"], metadata["height"]), (3840, 2160))
            self.assertEqual((metadata["profile"], metadata["pix_fmt"], metadata["color_range"]),
                             ("Main 10", "yuv420p10le", "tv"))
            self.assertEqual((metadata["color_space"], metadata["color_transfer"], metadata["color_primaries"]),
                             ("bt2020nc", "smpte2084", "bt2020"))
            centers = subprocess.check_output(["ffmpeg", "-nostdin", "-loglevel", "error", "-i", stream,
                                              "-vf", "crop=2:2:1920:1080", "-pix_fmt", "yuv420p10le",
                                              "-f", "rawvideo", "pipe:1"], timeout=30)
            reference = [expected_pixel(n) for n in range(1024)]
            indices = []
            for y, _, _, _, cb, cr in struct.iter_unpack("<6H", centers):
                err, index = min((max(abs(x - ref) for x, ref in zip((y, cb, cr), color)), n)
                                 for n, color in enumerate(reference))
                self.assertLess(err, 6, f"incorrect limited-range BT.2020 pixel {(y, cb, cr)}")
                indices.append(index)
            self.assertGreater(len(set(indices)), 60)
            self.assertTrue(any(i < 90 for i in indices))
            self.assertTrue(any(i > 100 for i in indices))

    def test_sdr_game_is_shown_at_reference_white_inside_the_hdr_stream(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            probe = path / "probe"
            stream = path / "video.h265"
            subprocess.run(["cc", "-O1", "-o", probe, LAYER / "tests/probe.c", "-I", LAYER / "vendor",
                            "-lvulkan", "-lm", "-lxcb"], check=True)
            env = {**os.environ, "MYGS_BENCH_HDR": "1", "MYGS_BENCH_DUMP": str(stream)}
            # 8-bit SDR frames, never resized. Frame 255 is (249, 253, 255): near white.
            subprocess.run([env["MYGS_TEST_GPU_BENCH"], "8", probe, "2000", "100000", "640", "360", "bgra", "8000"],
                           env=env, check=True, timeout=40)
            centers = subprocess.check_output(["ffmpeg", "-nostdin", "-loglevel", "error", "-i", stream,
                                              "-vf", "crop=2:2:1920:1080", "-pix_fmt", "yuv420p10le",
                                              "-f", "rawvideo", "pipe:1"], timeout=30)
            frames = list(struct.iter_unpack("<6H", centers))
            lumas = [frame[0] for frame in frames]
            self.assertGreater(len(lumas), 60, "an SDR game must yield frames in an HDR stream")
            self.assertGreater(len(set(lumas)), 30)
            # SDR white at 203 nits is PQ 0.58: limited-range code 64 + 876 * 0.58 = 572.
            print(f"brightest SDR luma code: {max(lumas)}")
            self.assertAlmostEqual(max(lumas), 572, delta=15)
            # BT.709 colours keep their place in BT.2020; stretched primaries reach Cr 271 and 740.
            self.assertTrue(all(440 < frame[5] < 620 for frame in frames), "SDR colours were stretched to BT.2020")


if __name__ == "__main__":
    unittest.main()
