"""Regenerate MyGS synthetic decoder workloads using FFmpeg (developer tool only)."""
import json
from pathlib import Path
import struct
import subprocess
import tempfile

OUT = Path(__file__).parent
for height, width in [(720, 1280), (1080, 1920), (1440, 2560), (2160, 3840)]:
    for codec in ("h264", "hevc", "av1"):
        for hdr in ([False] if codec == "h264" else [False, True]):
            depth = 10 if hdr else 8
            with tempfile.TemporaryDirectory() as temp:
                path = Path(temp) / "elementary"
                encoder, muxer, settings = {
                    "h264": ("libx264", "h264", ["-preset", "veryfast", "-tune", "zerolatency", "-crf", "32"]),
                    "hevc": ("libx265", "hevc", ["-preset", "ultrafast", "-x265-params", "pools=2:frame-threads=1:bframes=0:info=0", "-crf", "34"]),
                    "av1": ("libsvtav1", "obu", ["-preset", "11", "-svtav1-params", "lp=2:pred-struct=1", "-crf", "46"]),
                }[codec]
                subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i",
                                f"testsrc2=size={width}x{height}:rate=60",
                                "-vf", ("format=yuv420p10le,setparams=range=tv:color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc" if hdr else "format=yuv420p,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709"),
                                "-frames:v", "8", "-c:v", encoder, "-threads", "2", *settings,
                                "-pix_fmt", "yuv420p10le" if hdr else "yuv420p",
                                "-color_trc", "smpte2084" if hdr else "bt709",
                                "-color_primaries", "bt2020" if hdr else "bt709",
                                "-colorspace", "bt2020nc" if hdr else "bt709", "-color_range", "tv",
                                "-f", muxer, str(path)], check=True)
                tags = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-f", muxer, "-show_entries", "stream=color_transfer,color_primaries", "-of", "json", str(path)]))["streams"][0]
                assert tags == {"color_transfer": "smpte2084" if hdr else "bt709", "color_primaries": "bt2020" if hdr else "bt709"}, tags
                packets = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-f", muxer,
                    "-show_entries", "packet=pos,size", "-of", "json", str(path)]))["packets"]
                assert len(packets) == 8
                data = path.read_bytes()
                with (OUT / f"{codec}-{depth}-{height}.au").open("wb") as output:
                    for packet in packets:
                        start, length = int(packet["pos"]), int(packet["size"])
                        output.write(struct.pack("<I", length))
                        output.write(data[start:start + length])
