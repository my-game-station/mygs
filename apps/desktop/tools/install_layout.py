"""Installed paths shared by the installer and rollback, the same as mygs_library::layout."""
from pathlib import Path

APP_ID = 'app.mygs.desktop'
DESKTOP_ENTRY = f'{APP_ID}.desktop'
WRAPPERS = ('mygs', 'mygs-desktop')
HOST_UNIT = 'mygs-host.service'


def autostart_path(config: Path) -> Path:
    return config / 'autostart/mygs.desktop'


def host_cache(home: Path) -> Path:
    return home / '.local/opt/mygs/cache'


def control_socket(runtime: Path) -> Path:
    return runtime / 'mygs-host/control.sock'


def desktop_root(home: Path) -> Path:
    return home / '.local/opt/mygs'


def host_libexec(home: Path) -> Path:
    return desktop_root(home) / 'libexec'
