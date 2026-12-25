#!/usr/bin/env python3
"""Copy exact restored package notices and produce a distributable provenance manifest."""
import hashlib
import json
import pathlib
import shutil
import subprocess
import sys
from package_inputs import TARGET_FRAMEWORK, runtime_name, runtime_version, source_identity

source, output = (pathlib.Path(argument).resolve() for argument in sys.argv[1:3])
dotnet = sys.argv[3]
sdk = subprocess.check_output([dotnet, "--version"], text=True).strip()
runtime_pin = runtime_version(source)
cache_line = subprocess.check_output([dotnet, "nuget", "locals", "global-packages", "--list"], text=True)
cache = pathlib.Path(cache_line.split(":", 1)[1].strip())
notices = output / "notices"
notices.mkdir()
lock = json.loads((source / "packages.lock.json").read_text())
packages = lock["dependencies"][TARGET_FRAMEWORK]
runtime = cache / "microsoft.netcore.app.runtime.linux-x64" / runtime_pin
for name, metadata in packages.items():
    package = cache / name.lower() / metadata["resolved"]
    destination = notices / f"{name}-{metadata['resolved']}"
    destination.mkdir()
    for file in package.iterdir():
        if file.is_file() and (file.suffix == ".nuspec" or "license" in file.name.lower() or "notice" in file.name.lower()):
            shutil.copy2(file, destination / file.name)
    if not any("license" in file.name.lower() for file in destination.iterdir()):
        if name == "Google.Protobuf":
            shutil.copy2(source / "third-party" / "Google.Protobuf.LICENSE", destination / "LICENSE")
        elif name == "Microsoft.Extensions.FileProviders.Embedded":
            shutil.copy2(runtime / "LICENSE.TXT", destination / "LICENSE.TXT")
        else:
            raise SystemExit(f"Missing license in restored package: {name}")

for name in ["LICENSE.TXT", "THIRD-PARTY-NOTICES.TXT"]:
    shutil.copy2(runtime / name, notices / f"dotnet-{runtime_pin}-{name}")
shutil.copy2(source / "native" / "LICENSE.OpenSteamworks.Native", notices)
shutil.copy2(source.parents[2] / "LICENSE", output / "LICENSE")
shutil.copy2(source / "README.md", output / "README.md")
shutil.copy2(source / "packages.lock.json", notices)
provenance = {
    "source_sha256": source_identity(source),
    "sdk": sdk, "runtime": runtime_name(source), "platform": "linux-x64",
    "bindings": "OpenSteamworks 1.2.2", "valve_manifest": "latest, probed at install",
    "native_service_source": "https://github.com/OpenSteamClient/OpenSteamworks.Native/blob/aa95ea1494a2bf4469e51d6d6b83185286f8acb2/serviced/main.cpp",
    "protobuf_license_source": "https://github.com/protocolbuffers/protobuf/blob/v23.4/LICENSE",
    "dotnet_license_source": "https://github.com/dotnet/runtime/blob/v" + runtime_pin + "/LICENSE.TXT",
    "packages": packages,
}
(notices / "provenance.json").write_text(json.dumps(provenance, indent=2) + "\n")
checksums = {
    str(file.relative_to(output)): hashlib.sha256(file.read_bytes()).hexdigest()
    for file in sorted(output.rglob("*")) if file.is_file()
}
(output / "SHA256SUMS.json").write_text(json.dumps(checksums, indent=2) + "\n")
