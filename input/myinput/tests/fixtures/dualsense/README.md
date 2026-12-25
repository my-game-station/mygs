# Owner DualSense report fixtures

Recorded from the standard Sony 054c:0ce6
DualSense with MyGS and games closed. No output commands were sent.

USB inputs: 20 samples at one-second intervals while the owner was invited to
exercise the controls. Bluetooth inputs: 20 successive reports after reconnecting.
These are independent samples, not synchronized move pairs.

`usb-version.txt` is the USB device's bcdDevice read from sysfs (the device
release number reported by hidapi). Descriptors contain their actual byte lengths.
Feature ids are included in each binary. Their total lengths are 41 (05),
20 (09), and 64 (20) on both buses. On Bluetooth the final four bytes are a
CRC32 over A3 plus the preceding report bytes. On USB those four bytes are zero.
Bluetooth input CRC32 uses A1, output CRC32 uses A2. Input state starts at
Bluetooth byte 2 and USB byte 1.

Feature 09 controller address is replaced with 02:00:00:00:00:01 in report
byte order; its paired host address is zeroed. Bluetooth feature CRC is
recomputed after sanitization. No original pairing addresses are retained.
