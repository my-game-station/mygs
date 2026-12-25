"""Run one test command with a private AT-SPI registry and no display."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from gi.repository import Gio, GLib

STATUS = Gio.DBusNodeInfo.new_for_xml("""
<node>
  <interface name="org.a11y.Status">
    <property name="IsEnabled" type="b" access="read"/>
    <property name="ScreenReaderEnabled" type="b" access="read"/>
  </interface>
</node>
""").interfaces[0]
ROOT = "/org/a11y/atspi/accessible/root"


def run(directory, command):
    bus_socket = directory / "bus"
    address = f"unix:path={bus_socket}"
    config = directory / "bus.conf"
    config.write_text(f"""<busconfig>
  <type>session</type>
  <listen>{address}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow own="*"/>
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
  </policy>
</busconfig>
""")
    env = dict(os.environ, DBUS_SESSION_BUS_ADDRESS=address, AT_SPI_BUS_ADDRESS=address,
               XDG_RUNTIME_DIR=str(directory), GSETTINGS_BACKEND="memory",
               MYGS_PRIVATE_ATSPI_TEST="1")
    for display in ("DISPLAY", "WAYLAND_DISPLAY"):
        env.pop(display, None)
    registryd = next((str(path) for path in map(Path, (
        "/usr/lib/at-spi2-registryd", "/usr/libexec/at-spi2-registryd",
    )) if path.is_file()), None)
    if registryd is None:
        raise RuntimeError("AT-SPI registry executable is required")

    children = []
    try:
        children.append(subprocess.Popen(
            ["dbus-daemon", "--nofork", f"--config-file={config}"], env=env))
        for _ in range(100):
            if bus_socket.is_socket():
                break
            time.sleep(0.02)
        connection = Gio.DBusConnection.new_for_address_sync(
            address, Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
        enabled = False
        activation_scheduled = False

        def activate():
            nonlocal enabled
            enabled = True
            connection.emit_signal(
                None, "/org/a11y/bus", "org.freedesktop.DBus.Properties", "PropertiesChanged",
                GLib.Variant("(sa{sv}as)", ("org.a11y.Status",
                                           {"IsEnabled": GLib.Variant("b", True)}, [])))
            return False

        def status(_connection, _sender, _path, _interface, name):
            nonlocal activation_scheduled
            if name == "IsEnabled" and not activation_scheduled:
                activation_scheduled = True
                GLib.timeout_add(100, activate)
            return GLib.Variant("b", enabled)

        connection.register_object("/org/a11y/bus", STATUS, None, status, None)
        connection.call_sync(
            "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
            "RequestName", GLib.Variant("(su)", ("org.a11y.Bus", 0)), None,
            Gio.DBusCallFlags.NONE, 2000, None)
        children.append(subprocess.Popen([registryd], env=env))

        def ready():
            try:
                connection.call_sync(
                    "org.a11y.atspi.Registry", ROOT, "org.a11y.atspi.Accessible", "GetChildren",
                    None, None, Gio.DBusCallFlags.NO_AUTO_START, 200, None)
                return True
            except GLib.Error:
                return False

        for _ in range(100):
            if ready():
                break
            time.sleep(0.02)
        else:
            raise RuntimeError("Private AT-SPI registry did not start")

        child = subprocess.Popen(command, env=env)
        children.append(child)
        loop = GLib.MainLoop()

        def finished():
            if child.poll() is None:
                return True
            loop.quit()
            return False

        GLib.timeout_add(100, finished)
        loop.run()
        return child.returncode
    finally:
        for child in reversed(children):
            if child.poll() is None:
                child.terminate()
            child.wait(timeout=5)


if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit("Pass the accessibility test command after this script")
    with tempfile.TemporaryDirectory(prefix="mygs-atspi-", dir=os.environ.get("TMPDIR", "/tmp")) as scratch:
        raise SystemExit(run(Path(scratch), sys.argv[1:]))
