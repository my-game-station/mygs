# Linux streaming player

Normal Linux playback uses `LivePlayer`. It accepts H.264 and HEVC Annex B access units or AV1 OBU temporal units. HDR playback decodes BT.2020/PQ and presents ten-bit RGB to a Wayland HDR10 swapchain. The receiver probes decoder throughput and checks the actual display before a new HDR session. See the [streaming guide](../../docs/streaming/README.md).
