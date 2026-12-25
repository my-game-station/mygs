"""Generate one lossless Main 10 frame from nominal 10-bit BT.2020 NCL YCbCr."""
import subprocess
import struct
from pathlib import Path

# Ten-bit nonlinear R'G'B' (ST 2084) reference patches, row-major.
patches = [(0, 0, 0), (5, 5, 5), (64, 64, 64), (512, 512, 512),
           (800, 0, 0), (0, 800, 0), (0, 0, 800), (126, 428, 765),
           (750, 750, 750), (751, 751, 751), (940, 940, 940), (1023, 1023, 1023)]
size = 64
width = 4 * size
height = 3 * size
codes = []
for red, green, blue in patches:
    y = 0.2627 * red + 0.6780 * green + 0.0593 * blue
    cb = (blue - y) / (2 * (1 - 0.0593))
    cr = (red - y) / (2 * (1 - 0.2627))
    codes.append([round(64 + 876 * y / 1023), round(512 + 896 * cb / 1023), round(512 + 896 * cr / 1023)])
planes = bytearray()
for channel, divisor in [(0, 1), (1, 2), (2, 2)]:
    for row in range(height // divisor):
        for col in range(width // divisor):
            index = (row * divisor // size) * 4 + col * divisor // size
            planes.extend(struct.pack("<H", codes[index][channel]))
subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pixel_format", "yuv420p10le",
                "-video_size", f"{width}x{height}", "-i", "pipe:0", "-frames:v", "1", "-c:v", "libx265",
                "-preset", "ultrafast", "-x265-params",
                "lossless=1:pools=1:info=0:colorprim=9:transfer=16:colormatrix=9",
                "-f", "hevc", str(Path(__file__).with_name("pq-patches.hevc"))], input=planes, check=True)
