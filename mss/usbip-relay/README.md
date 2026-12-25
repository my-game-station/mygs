# USB device forwarding

A Linux device that plays a game can lend one of its USB devices to the host for that stream, after the host's owner
allowed it. MIT.

## How it works

1. The device reads its USB device from sysfs (`UsbDevice::read`) and asks the host on the
   feature route `POST /mygs/v1/usb/forward`. The host's owner answers a notification; the
   device repeats the ask until it reads `allowed` or `denied`.
2. The device opens a stream of its paired connection with `session.usb_attach`. The host
   checks that the device plays the running game, and the owner's answer
   again, then gives one end of a Unix socket pair to `vhci-hcd` (`import`).
3. The device gives one end of its own socket pair to the `usbip-host` driver (`export`).
4. `relay` copies the two kernels' USB/IP bytes over the stream. Nothing parses them and no
   TCP port is opened.
5. When the stream or the session ends, the host writes the port to vhci's
   `detach` and the device writes `-1` to `usbip_sockfd`. Closing the sockets has the same
   effect if a process dies first.

Controllers MyGS maps natively and USB hubs are refused (`UsbDevice::validate`).

The ask is the device's claim, and the remote side serves the descriptors. While a device is
attached the host reads what its own kernel enumerated on the vhci port (`Imported::check`,
sysfs `descriptors` and the input devices under it) and detaches when the vendor, product or
class differ from the claim the owner allowed, or when it is a keyboard, mouse, disk or hub:
those reach the whole host, not only the game.

## One-time root setup (MyGS does not do this)

MyGS never loads modules, binds drivers or changes sysfs permissions. The owner does, once
per machine, as root.

On the host (the machine the game runs on):

```sh
modprobe vhci-hcd # or a file in /etc/modules-load.d/
# Let the host's user attach and detach (repeat after each boot, or use tmpfiles.d):
chgrp input /sys/devices/platform/vhci_hcd.0/attach /sys/devices/platform/vhci_hcd.0/detach
chmod g+w /sys/devices/platform/vhci_hcd.0/attach /sys/devices/platform/vhci_hcd.0/detach
```

On the device with the USB device (needs the `usbip` tool from the kernel tools package):

```sh
modprobe usbip-host
myclient --list-usb # bus id and name of each candidate
usbip bind -b 1-2 # takes the device away from its local driver
chgrp input /sys/bus/usb/devices/1-2/usbip_sockfd
chmod g+w /sys/bus/usb/devices/1-2/usbip_sockfd
```

The user that runs MyGS must be in the group named above (`input` here). After playing,
`usbip unbind -b 1-2` gives the device back to its local driver.

Then start the stream with `--forward-usb 1-2` and allow the device in the host's
notification.

## Limits

- Never run against the real kernel drivers or a real device. That the drivers accept a Unix
  socket pair is read from the kernel source, not measured.
- SuperSpeed Plus devices are attached as SuperSpeed.
- The host's answer is kept in memory: a host restart asks again.
- The check runs every 10 ms, after the kernel bound its drivers: a forbidden device exists
  for up to that long. Network adapters and other classes are not refused.
- Each direction uses a 32 KiB buffer and a 5 second stalled-write deadline; there is no
  unbounded queue. Isochronous devices (audio, cameras) may not keep their timing over a
  network.

## Verification

`cargo test -p mss-usbip-relay`: device validation and sysfs reading, port choice, refusals
that change nothing, a fake device over real pinned QUIC on loopback with fake sysfs and fake
kernel sockets including teardown, clean-EOF delivery and wrong-certificate rejection.
