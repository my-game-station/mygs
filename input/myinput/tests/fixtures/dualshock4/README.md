# DualShock 4 report fixtures

Written by hand from the documented report layout (the
Linux hid-playstation driver's behaviour, studied only). They are not recordings: no
DualShock 4 was at hand. Replace them with recordings from a real pad when one is.

- `bt-input-00.bin`: a full Bluetooth input 0x11, 78 bytes, four touch reports, CRC32
  over A1 plus the report. `usb-input-00.bin` is the same state as the USB input 0x01:
  the 32 common bytes, the touch count clamped to 3, three touch reports, 3 zero bytes.
- `bt-feature-05.bin`: Bluetooth calibration 0x05, 41 bytes, CRC32 over A3 plus the
  report, gyro ranges in the Bluetooth order (pitch+, yaw+, roll+, pitch-, yaw-, roll-).
  `usb-feature-02.bin` is the same calibration as USB 0x02, 37 bytes, gyro ranges paired.
- `feature-a3.bin`: firmware report 0xa3, 49 bytes, the same on both buses.
- `usb-feature-12.bin`: USB pairing report 0x12, 16 bytes, address 02:00:00:00:00:01
  stored least significant byte first; host address zeroed.
