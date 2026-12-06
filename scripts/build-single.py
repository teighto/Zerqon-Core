#!/usr/bin/env python3
"""Build one self-contained Zerqon executable with Java libraries and notices embedded."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
LINUX_TARGET = "x86_64-unknown-linux-musl"
DOCS = ("README.md", "LICENSE")


def run(*args, env=None):
    subprocess.run([str(value) for value in args], cwd=ROOT, check=True, env=env)


def stage(bundle: Path):
    if bundle.exists():
        shutil.rmtree(bundle)
    libraries = ROOT / "libraries"
    if not (libraries / "gson-2.13.2.jar").is_file():
        raise SystemExit("libraries/ is empty; run scripts/build-java-plugins.py first")
    shutil.copytree(libraries, bundle / "libraries", ignore=shutil.ignore_patterns(".zerqon-bundle"))
    notices = ROOT / "target/release-notices"
    for name in ("THIRD-PARTY-NOTICES.txt", "PAPER-LICENSES.txt"):
        if (notices / name).is_file():
            shutil.copy2(notices / name, bundle / name)
    for name in DOCS:
        shutil.copy2(ROOT / name, bundle / name)
    (bundle / "docs").mkdir()
    for document in (ROOT / "docs").glob("*.md"):
        shutil.copy2(document, bundle / "docs" / document.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "dist/single")
    parser.add_argument("--skip-notices", action="store_true")
    args = parser.parse_args()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    if not args.skip_notices:
        run(sys.executable, ROOT / "scripts/collect-licenses.py", "--output", ROOT / "target/release-notices/THIRD-PARTY-NOTICES.txt")
        run(sys.executable, ROOT / "scripts/collect-paper-licenses.py")
    bundle = ROOT / "target/bundle"
    stage(bundle)
    env = dict(os.environ, ZERQON_BUNDLE_DIR=str(bundle))
    command = ["cargo", "build", "-p", "zerqon", "--release", "--locked"]
    if os.name == "nt":
        built = ROOT / "target/release/zerqon.exe"
        name = f"zerqon-{version}-windows-x86_64.exe"
    else:
        command += ["--target", LINUX_TARGET]
        built = ROOT / f"target/{LINUX_TARGET}/release/zerqon"
        name = f"zerqon-{version}-linux-x86_64"
    run(*command, env=env)
    args.output.mkdir(parents=True, exist_ok=True)
    destination = args.output / name
    shutil.copy2(built, destination)
    if os.name != "nt":
        destination.chmod(0o755)
    print(f"Built {destination} ({destination.stat().st_size // (1024 * 1024)} MiB)")


if __name__ == "__main__":
    main()
