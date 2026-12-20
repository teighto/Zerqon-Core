#!/usr/bin/env python3
"""Build one self-contained Zerqon executable with Java libraries and notices embedded."""

import argparse
import hashlib
import os
import platform
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
LINUX_TARGET = "x86_64-unknown-linux-musl"
RELEASE = runpy.run_path(str(Path(__file__).with_name("package-release.py")))
GSON_SHA256 = runpy.run_path(str(Path(__file__).with_name("build-java-plugins.py")))["GSON_SHA256"]


def run(*args, env=None):
    subprocess.run([str(value) for value in args], cwd=ROOT, check=True, env=env)


def write_checksum(executable: Path):
    with executable.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    executable.with_name(executable.name + ".sha256").write_bytes(
        f"{digest}  {executable.name}\n".encode("utf-8")
    )


def stage(bundle: Path, *, defer_java=False):
    """Stage only managed inputs, without copying local libraries or deleting a previous stage."""
    bundle.mkdir(parents=True, exist_ok=False)
    version = RELEASE["release_version"](ROOT)
    paper = RELEASE["paper_dependencies"](ROOT)
    allowed = RELEASE["allowlist"](version, "windows-x86_64", paper)
    sources = {
        name: path for name, path in allowed.items()
        if name.startswith(("libraries/", "docs/", "scripts/", "tools/", "crates/"))
        or name.endswith(".md") or name == "LICENSE"
    }
    for name in ("docs/INSTALL_SIZE.md", "docs/PROTOCOL.md"):
        sources[name] = name
    for name in ("THIRD-PARTY-NOTICES.txt", "PAPER-LICENSES.txt"):
        sources[name] = "target/release-notices/" + name
    pinned = {"libraries/paper/" + name: checksum for name, checksum in paper.items()}
    pinned["libraries/gson-2.13.2.jar"] = GSON_SHA256
    if len({name.casefold() for name in sources}) != len(sources) or len(sources) > 512:
        raise ValueError("Invalid bundle member list")
    total = 0
    payload = bundle / ("zerqon-lazy.zip" if defer_java else "zerqon-full.zip")
    with zipfile.ZipFile(payload, mode="x", compression=zipfile.ZIP_DEFLATED) as archive:
        for name, relative in sorted(sources.items()):
            source = RELEASE["project_file"](ROOT, relative)
            if not 0 < source.stat().st_size <= 64 * 1024**2:
                raise ValueError(f"Unexpected bundle file size: {relative}")
            data = source.read_bytes()
            total += len(data)
            if total > 256 * 1024**2:
                raise ValueError("Unpacked bundle exceeds 256 MiB")
            if name in pinned and hashlib.sha256(data).hexdigest() != pinned[name]:
                raise ValueError(f"Bundle dependency checksum mismatch: {name}")
            RELEASE["archive_entry"](archive, name, data)
    with zipfile.ZipFile(payload) as archive:
        if archive.testzip() is not None or len(archive.infolist()) != len(sources):
            raise ValueError("Invalid bundle archive")
    print(f"Embedded payload: {len(sources)} files, {total} bytes compressed to {payload.stat().st_size}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "dist/single")
    parser.add_argument("--skip-notices", action="store_true", help="Reuse previously generated release notices")
    parser.add_argument("--defer-java", action="store_true",
                        help="Unpack Java libraries only when a Java plugin is present at startup")
    parser.add_argument("--target", choices=("linux", "windows"))
    args = parser.parse_args()
    version = RELEASE["release_version"](ROOT)
    if not args.skip_notices:
        run(sys.executable, ROOT / "scripts/collect-licenses.py", "--output", ROOT / "target/release-notices/THIRD-PARTY-NOTICES.txt")
        run(sys.executable, ROOT / "scripts/collect-paper-licenses.py")
    linux = args.target == "linux" or (args.target is None and os.name != "nt")
    if linux:
        tool = "build" if platform.system() == "Linux" else "zigbuild"
        command = ["cargo", tool, "-p", "zerqon", "--release", "--locked", "--target", LINUX_TARGET]
        built = ROOT / f"target/{LINUX_TARGET}/release/zerqon"
        name = f"zerqon-{version}-linux-x86_64"
    else:
        command = ["cargo", "build", "-p", "zerqon", "--release", "--locked"]
        built = ROOT / "target/release/zerqon.exe"
        name = f"zerqon-{version}-windows-x86_64.exe"
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="zerqon-single-", dir=ROOT / "target") as temporary:
        bundle = Path(temporary) / "bundle"
        stage(bundle, defer_java=args.defer_java)
        run(*command, env=dict(os.environ, ZERQON_BUNDLE_DIR=str(bundle)))
    args.output.mkdir(parents=True, exist_ok=True)
    if args.defer_java:
        name = f"zerqon-{version}-deferred-" + name.removeprefix(f"zerqon-{version}-")
    destination = args.output / name
    strip = shutil.which("llvm-strip") or next(
        (str(path) for path in (Path.home() / ".rustup/toolchains").glob("*/lib/rustlib/*/bin/llvm-strip*")), None
    )
    if linux and strip:
        run(strip, "--strip-debug", "-o", destination, built)
    else:
        shutil.copy2(built, destination)
    if linux:
        destination.chmod(0o755)
    write_checksum(destination)
    print(f"Built {destination} ({destination.stat().st_size // (1024 * 1024)} MiB)")


if __name__ == "__main__":
    main()
