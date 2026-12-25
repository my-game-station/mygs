"""Regenerate the codec test matrix samples with FFmpeg (developer tool only).

Each sample is 16 frames of testsrc2 at 384x216, 60 fps, a restart picture every
8 frames (frames 0 and 8) and no B frames, written as length-prefixed access units:
a little-endian u32 size, then one Annex B access unit or AV1 temporal unit.
"""
import json
from pathlib import Path
import struct
import subprocess
import os
import tempfile

OUT = Path(__file__).parent
SIZE, RATE, FRAMES, GOP = "384x216", 60, 16, 8
SDR_TAGS = "range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709"
PQ_TAGS = "range=tv:color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc"
SDR = ["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", "-color_range", "tv"]
PQ = ["-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc", "-color_range", "tv"]
X264 = ["-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency", "-crf", "30",
        "-x264-params", f"keyint={GOP}:min-keyint={GOP}:scenecut=0:bframes=0"]
X265 = f"keyint={GOP}:min-keyint={GOP}:scenecut=0:bframes=0:open-gop=0:repeat-headers=1:pools=2:frame-threads=1:info=0"
HDR10 = "hdr10=1:hdr10-opt=0:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400"
SVT = f"keyint={GOP}:irefresh-type=2:pred-struct=1:lp=2"
SVT_HDR = "mastering-display=G(0.265,0.690)B(0.150,0.060)R(0.680,0.320)WP(0.3127,0.3290)L(1000,0.0001):content-light=1000,400"

# name: (muxer, pixel format, colour tags, encoder arguments)
SAMPLES = {
    "h264-main": ("h264", "yuv420p", SDR, X264),
    "h264-444": ("h264", "yuv444p", SDR, X264),
    "hevc-main": ("hevc", "yuv420p", SDR, ["-c:v", "libx265", "-preset", "ultrafast", "-crf", "32", "-x265-params", X265]),
    "hevc-main10-hdr10": ("hevc", "yuv420p10le", PQ, ["-c:v", "libx265", "-preset", "ultrafast", "-crf", "32", "-x265-params", f"{X265}:{HDR10}"]),
    "hevc-444": ("hevc", "yuv444p", SDR, ["-c:v", "libx265", "-preset", "ultrafast", "-crf", "32", "-x265-params", X265]),
    "av1-8": ("obu", "yuv420p", SDR, ["-c:v", "libsvtav1", "-preset", "11", "-crf", "44", "-svtav1-params", SVT]),
    "av1-10-hdr10": ("obu", "yuv420p10le", PQ, ["-c:v", "libsvtav1", "-preset", "11", "-crf", "44", "-svtav1-params", f"{SVT}:{SVT_HDR}"]),
}


def probe(muxer, path, entries, *extra):
    return json.loads(subprocess.check_output(
        ["ffprobe", "-v", "error", "-f", muxer, *extra, "-show_entries", entries, "-of", "json", str(path)]))


for name, (muxer, pixel, colour, encoder) in SAMPLES.items():
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "elementary"
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"testsrc2=size={SIZE}:rate={RATE}",
                        "-vf", f"format={pixel},setparams={PQ_TAGS if colour is PQ else SDR_TAGS}", "-frames:v", str(FRAMES), "-threads", "2", *encoder,
                        "-pix_fmt", pixel, *colour, "-f", muxer, str(path)], check=True,
                       env={**os.environ, "SVT_LOG": "1"})
        stream = probe(muxer, path, "stream=pix_fmt,color_transfer")["streams"][0]
        assert stream["pix_fmt"] == pixel, (name, stream)
        if colour is PQ:
            assert stream["color_transfer"] == "smpte2084", (name, stream)
            side = probe(muxer, path, "frame=side_data_list", "-read_intervals", "%+#1", "-show_frames")["frames"][0]
            kinds = {item["side_data_type"] for item in side.get("side_data_list", [])}
            assert {"Mastering display metadata", "Content light level metadata"} <= kinds, (name, kinds)
        packets = probe(muxer, path, "packet=pos,size,flags")["packets"]
        assert len(packets) == FRAMES, (name, len(packets))
        keys = [index for index, packet in enumerate(packets) if packet["flags"].startswith("K")]
        assert keys == list(range(0, FRAMES, GOP)), (name, keys)
        data = path.read_bytes()
        with (OUT / f"{name}.au").open("wb") as output:
            for packet in packets:
                start, length = int(packet["pos"]), int(packet["size"])
                output.write(struct.pack("<I", length))
                output.write(data[start:start + length])
