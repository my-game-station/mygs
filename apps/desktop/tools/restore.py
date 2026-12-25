#!/usr/bin/env python3
"""Restore files preserved by install.py from a backup directory manifest.

Each install.py run writes a timestamped backup dir under
the desktop installation's backups/ folder containing a manifest.json that lists every
file it replaced and that file's original path. This tool puts exactly those
files back. It never guesses: a file is restored only if the manifest names it.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys
from install_layout import (
    APP_ID, DESKTOP_ENTRY, HOST_UNIT, WRAPPERS, autostart_path, desktop_root, host_libexec,
)


def backups_root() -> Path:
    return desktop_root(Path.home()) / 'backups'


def replace_file(saved: Path, dest: Path) -> None:
    """Copy beside the destination, then rename over it: a running binary is never written in place."""
    dest.parent.mkdir(parents=True, exist_ok=True)
    staged = dest.with_name(f'.{dest.name}.restore')
    shutil.copy2(saved, staged)
    os.replace(staged, dest)


def digest(path: Path) -> str:
    value = hashlib.sha256()
    with path.open('rb') as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b''):
            value.update(chunk)
    return value.hexdigest()


def list_backups() -> int:
    root = backups_root()
    if not root.is_dir():
        print(f'No backups directory at {root}')
        return 0
    dirs = sorted(p for p in root.iterdir() if p.is_dir())
    if not dirs:
        print(f'No backups under {root}')
        return 0
    for d in dirs:
        manifest = d / 'manifest.json'
        if manifest.is_file():
            try:
                data = json.loads(manifest.read_text())
                count = len(data.get('files', []))
            except (OSError, ValueError):
                count = '?'
            print(f'{d}  ({count} files)')
        else:
            print(f'{d}  (no manifest)')
    return 0


def restore(backup: Path, dry_run: bool) -> int:
    manifest_path = backup / 'manifest.json'
    if not manifest_path.is_file():
        print(f'No manifest.json in {backup}', file=sys.stderr)
        return 1
    try:
        data = json.loads(manifest_path.read_text())
    except (OSError, ValueError) as exc:
        print(f'Cannot read manifest: {exc}', file=sys.stderr)
        return 1
    files = data.get('files', [])
    created_files = data.get('created_files', [])
    if not files and not created_files:
        print('Manifest lists no files; nothing to restore.')
        return 0
    errors = 0
    for entry in files:
        name = entry.get('name')
        original = entry.get('original')
        if not name or not original:
            print(f'Skipping malformed manifest entry: {entry!r}', file=sys.stderr)
            errors += 1
            continue
        saved = backup / name
        dest = Path(original)
        if not saved.is_file():
            print(f'Missing backup copy, skipping: {saved}', file=sys.stderr)
            errors += 1
            continue
        if dry_run:
            print(f'Would restore {dest}  <-  {saved}')
            continue
        replace_file(saved, dest)
        print(f'Restored {dest}')
    # A restored layer is the old layer: files a newer layer added are removed.
    layer_files = {Path(e['original']) for e in files if str(e.get('name', '')).startswith('vulkan-layer/') and e.get('original')}
    for layer_dir in {p.parent for p in layer_files}:
        if any(Path(e.get('original', '')).parent == layer_dir for e in created_files):
            continue  # New manifests record exact introduced files below.
        if not layer_dir.is_dir():
            continue
        for extra in sorted(layer_dir.iterdir()):
            if extra.is_file() and extra not in layer_files and not errors:
                if dry_run:
                    print(f'Would remove {extra} (not in the backed-up layer)')
                else:
                    extra.unlink()
                    print(f'Removed {extra} (not in the backed-up layer)')
    # A self-contained runtime is a whole package. Leaving a newer DLL behind
    # would invalidate its exact inventory or let an old helper load new code.
    label = 'desktop-steam-core'
    entries = [entry for entry in files if str(entry.get('name', '')).startswith(label + '/') and entry.get('original')]
    if entries and not errors:
        expected = {Path(entry['original']) for entry in entries}
        first = entries[0]
        relative = Path(first['name']).relative_to(label)
        directory = Path(first['original']).parents[len(relative.parts) - 1]
        introduced = any(directory in Path(entry.get('original', '')).parents for entry in created_files)
        for extra in () if introduced else sorted(directory.rglob('*')):
            if (extra.is_file() or extra.is_symlink()) and extra not in expected:
                if dry_run:
                    print(f'Would remove {extra} (not in the backed-up Steam runtime)')
                else:
                    extra.unlink()
                    print(f'Removed {extra} (not in the backed-up Steam runtime)')
    home = Path.home()
    root = desktop_root(home)
    libexec = host_libexec(home)
    config = Path(os.environ.get('XDG_CONFIG_HOME') or home / '.config')
    apps = home / '.local/share/applications'
    exact_paths = {
        root / 'mygs', root / 'mygs-sign-in', root / 'icon.png',
        apps / DESKTOP_ENTRY, apps / 'streamscope.desktop',
        autostart_path(config),
        home / '.local/share/icons/hicolor/256x256/apps' / f'{APP_ID}.png',
        config / 'systemd/user' / HOST_UNIT,
        *(home / '.local/bin' / name for name in WRAPPERS),
    }
    removable_roots = [libexec / name for name in ('gamescope-pts', 'vulkan-layer', 'steam-runtime')]
    removals = []
    for entry in created_files:
        original, expected = entry.get('original'), entry.get('sha256')
        destination = Path(original) if isinstance(original, str) else None
        bundle_file = destination is not None and libexec in destination.parents
        if ((destination not in exact_paths and not bundle_file)
                or destination.resolve() != destination
                or not isinstance(expected, str) or len(expected) != 64):
            print('Invalid newly installed file entry; nothing was removed.', file=sys.stderr)
            errors += 1
            continue
        if not destination.exists() and not destination.is_symlink():
            continue
        if destination.is_symlink() or not destination.is_file() or digest(destination) != expected:
            print(f'File changed since this install; retained {destination}', file=sys.stderr)
            errors += 1
            continue
        removals.append(destination)
    if not errors:
        for destination in removals:
            if dry_run:
                print(f'Would remove {destination} (introduced by this install)')
            else:
                destination.unlink()
                print(f'Removed {destination} (introduced by this install)')
        if not dry_run:
            # A first-time bundle rollback should leave no discoverable empty runtime.
            for root in removable_roots:
                parents = {parent for file in removals for parent in file.parents
                           if parent == root or root in parent.parents}
                for directory in sorted(parents, key=lambda p: len(p.parts), reverse=True):
                    if directory.is_dir() and not any(directory.iterdir()):
                        directory.rmdir()
    if errors:
        print(f'{errors} entr{"y" if errors == 1 else "ies"} could not be restored.', file=sys.stderr)
    return 1 if errors else 0


def main() -> int:
    parser = argparse.ArgumentParser(description='Restore files preserved by install.py.')
    parser.add_argument('--backup', type=Path, help='Backup directory to restore from (contains manifest.json)')
    parser.add_argument('--list', action='store_true', help='List available backups and exit')
    parser.add_argument('--dry-run', action='store_true', help='Show what would be restored without writing')
    args = parser.parse_args()
    if args.list:
        return list_backups()
    if args.backup:
        if not args.backup.is_dir():
            print(f'Not a directory: {args.backup}', file=sys.stderr)
            return 1
        return restore(args.backup, args.dry_run)
    parser.error('Pass --list or --backup <dir>')


if __name__ == '__main__':
    raise SystemExit(main())
