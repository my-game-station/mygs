#!/usr/bin/env python3
"""Stage the pinned external Epic helper for a MyGS build. Never accesses accounts."""
import package_tool
from package_tool import digest, fetch  # noqa: F401  (fetch is patched by tests)

TOOL = 'legendary'
DEFAULT_DESTINATION = package_tool.default_destination(TOOL)
PACKAGE_FILES = package_tool.package_files(TOOL)


def release():
    return package_tool.release(TOOL)


def architecture(value=None):
    return package_tool.architecture(TOOL, value, release())


def provenance(arch):
    return package_tool.provenance(TOOL, arch, release())


def validate_bundle(directory, arch=None):
    return package_tool.validate_bundle(TOOL, directory, arch, release())


def prepare(destination=DEFAULT_DESTINATION, arch=None):
    # Look release and fetch up here at call time, so this module's pins and downloader apply.
    package_tool.prepare(TOOL, destination, arch, release(), lambda *a: fetch(*a))


if __name__ == '__main__':
    package_tool.main(TOOL)
