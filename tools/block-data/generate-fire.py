import argparse
import os
from pathlib import Path
import subprocess
import tempfile

from generate import ROOT, BUNDLE_SHA1, SERVER_SHA256, checked_hash


def main():
    parser = argparse.ArgumentParser(description="Export Minecraft 26.3 fire support and flammability by state")
    parser.add_argument("--data", type=Path, default=ROOT / ".cache/vanilla/26.3")
    parser.add_argument("--java", default="java")
    parser.add_argument("--javac", default="javac")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = args.data.resolve()
    server = data / "versions/26.3/server-26.3.jar"
    checked_hash(data / "server.jar", "sha1", BUNDLE_SHA1)
    checked_hash(server, "sha256", SERVER_SHA256)
    source = Path(__file__).resolve().with_name("FireFacts.java")
    with tempfile.TemporaryDirectory(prefix="zerqon-fire-") as directory:
        stage = Path(directory)
        paths = [stage, server, *sorted((data / "libraries").rglob("*.jar"))]
        classpath = os.pathsep.join(map(str, paths))
        subprocess.run([args.javac, "--release", "25", "-cp", classpath, "-d", directory, source],
                       cwd=stage, check=True)
        subprocess.run([args.java, "-cp", classpath, "FireFacts", "fire.bin", "odds.bin"],
                       cwd=stage, check=True)
        result = (stage / "fire.bin").read_bytes()
        odds = (stage / "odds.bin").read_bytes()
    if len(result) != (35723 + 3) // 4 or len(odds) != 1 + 3 * odds[0] + 35723:
        raise ValueError("Unexpected block state count")
    for name, value in (("fire", result), ("fire-odds", odds)):
        target = ROOT / f"crates/zerqon-blocks/assets/{name}-26.3.bin"
        if args.check:
            if target.read_bytes() != value:
                raise ValueError(f"{name} data differs from the official server")
        else:
            target.write_bytes(value)
    print(f"Checked {len(result) + len(odds)} bytes of Minecraft 26.3 fire data")


if __name__ == "__main__":
    main()
