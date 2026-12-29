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


def publish(built: Path, output: Path, linux: bool, strip):
    """Prepare a separate copy and publish it atomically without replacing an existing file."""
    output.mkdir(parents=True, exist_ok=True)
    destination = output / ("zerqon" if linux else "zerqon.exe")
    with tempfile.TemporaryDirectory(prefix=".zerqon-publish-", dir=output) as temp:
        candidate = Path(temp) / destination.name
        if linux and strip:
            run(strip, "--strip-debug", "-o", candidate.resolve(), built)
        else:
            shutil.copyfile(built, candidate)
        if linux:
            candidate.chmod(0o755)
        with candidate.open("rb") as source:
            digest = hashlib.file_digest(source, "sha256").hexdigest()
        os.link(candidate, destination)
    print(f"Built {destination} ({destination.stat().st_size} bytes)")
    print(f"SHA-256 {digest}  {destination.name}")


def stage(bundle: Path, *, defer_java=True):
    """Stage only managed inputs, without copying local libraries or deleting a previous stage."""
    bundle.mkdir(parents=True, exist_ok=False)
    version = RELEASE["release_version"](ROOT)
    paper = RELEASE["paper_dependencies"](ROOT)
    allowed = RELEASE["allowlist"](version, "windows-x86_64", paper)
    sources = {name: path for name, path in allowed.items()
               if name.startswith("libraries/") and name.endswith(".jar")}
    if len(sources) != 54 or len(sources) != len(paper) + 4:
        raise ValueError("Expected 50 pinned Paper dependencies and four Java runtime JARs")
    sources["LICENSE"] = "LICENSE"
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
        if archive.testzip() is not None or archive.namelist() != sorted(sources):
            raise ValueError("Invalid bundle archive")
    print(f"Embedded payload: {len(sources)} files, {total} bytes compressed to {payload.stat().st_size}")


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "dist/single")
    parser.add_argument("--skip-notices", action="store_true", help="Reuse previously generated release notices")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--defer-java", dest="defer_java", action="store_true",
                      help="Unpack Java libraries only when a Java plugin is present at startup (default)")
    mode.add_argument("--eager-java", dest="defer_java", action="store_false",
                      help="Unpack the Java libraries on first use of the server")
    parser.set_defaults(defer_java=True)
    parser.add_argument("--target", choices=("linux", "windows"))
    return parser.parse_args(argv)


def main():
    args = parse_args()
    linux = args.target == "linux" or (args.target is None and os.name != "nt")
    destination = args.output / ("zerqon" if linux else "zerqon.exe")
    if os.path.lexists(destination):
        raise SystemExit(f"Output already exists: {destination}. Choose a new --output directory.")
    if not args.skip_notices:
        run(sys.executable, ROOT / "scripts/collect-licenses.py", "--output", ROOT / "target/release-notices/THIRD-PARTY-NOTICES.txt")
        run(sys.executable, ROOT / "scripts/collect-paper-licenses.py")
    if linux:
        tool = "build" if platform.system() == "Linux" else "zigbuild"
        command = ["cargo", tool, "-p", "zerqon", "--release", "--locked", "--target", LINUX_TARGET]
        built = ROOT / f"target/{LINUX_TARGET}/release/zerqon"
    else:
        command = ["cargo", "build", "-p", "zerqon", "--release", "--locked"]
        built = ROOT / "target/release/zerqon.exe"
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="zerqon-single-", dir=ROOT / "target") as temporary:
        bundle = Path(temporary) / "bundle"
        stage(bundle, defer_java=args.defer_java)
        run(*command, env=dict(os.environ, ZERQON_BUNDLE_DIR=str(bundle)))
    strip = shutil.which("llvm-strip") or next(
        (str(path) for path in (Path.home() / ".rustup/toolchains").glob("*/lib/rustlib/*/bin/llvm-strip*")), None
    )
    publish(built, args.output, linux, strip)


if __name__ == "__main__":
    main()
