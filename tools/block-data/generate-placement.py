import argparse
import gzip
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zlib

from generate import ROOT, BUNDLE_SHA1, SERVER_SHA256, checked_hash

# One of this many cases goes into the repository, spread over all items.
STEP = 20


def sample(lines):
    """A part of the cases that still holds every item and kind of case."""
    seen = {}
    kept = []
    for line in lines:
        key = tuple(line.split(" ", 2)[:2])
        count = seen.get(key, 0)
        # The offset by item makes different items show different supports.
        if (count + zlib.crc32(key[1].encode())) % STEP == 0 or count == 0:
            kept.append(line)
        seen[key] = count + 1
    return kept


def main():
    parser = argparse.ArgumentParser(
        description="Record how the original Minecraft 26.3 server places blocks")
    parser.add_argument("--data", type=Path, default=ROOT / ".cache/vanilla/26.3")
    parser.add_argument("--eula", type=Path, help="your accepted eula.txt; the original server asks for it")
    parser.add_argument("--facts", type=Path, help="use this complete recording instead of a new one")
    parser.add_argument("--output", type=Path, help="keep the complete recording in this file")
    parser.add_argument("--java", default="java")
    parser.add_argument("--javac", default="javac")
    args = parser.parse_args()
    if args.facts:
        text = args.facts.read_text(encoding="utf-8")
    else:
        if not args.eula or "eula=true" not in args.eula.read_text(encoding="utf-8").replace(" ", ""):
            parser.error("--eula must name an eula.txt that you have accepted")
        data = args.data.resolve()
        server = data / "versions/26.3/server-26.3.jar"
        checked_hash(data / "server.jar", "sha1", BUNDLE_SHA1)
        checked_hash(server, "sha256", SERVER_SHA256)
        source = Path(__file__).resolve().with_name("PlacementFacts.java")
        with tempfile.TemporaryDirectory(prefix="zerqon-placement-") as directory:
            stage = Path(directory)
            shutil.copyfile(args.eula, stage / "eula.txt")
            (stage / "server.properties").write_text(
                "level-type=minecraft\\:flat\nserver-ip=127.0.0.1\nserver-port=0\nonline-mode=false\n"
                "spawn-protection=0\nview-distance=3\nsimulation-distance=3\n", encoding="utf-8")
            paths = [stage, server, *sorted((data / "libraries").rglob("*.jar"))]
            classpath = os.pathsep.join(map(str, paths))
            subprocess.run([args.javac, "--release", "25", "-cp", classpath, "-d", directory, source],
                           cwd=stage, check=True)
            subprocess.run([args.java, "-Xmx2G", "--add-opens", "java.base/java.lang=ALL-UNNAMED",
                            "-cp", classpath, "PlacementFacts", "facts.txt.gz"], cwd=stage, check=True)
            text = gzip.decompress((stage / "facts.txt.gz").read_bytes()).decode()
    if args.output:
        args.output.write_text(text, encoding="utf-8", newline="\n")
    lines = text.splitlines()
    kept = sample(lines)
    target = ROOT / "crates/zerqon-blocks/tests/fixtures/placement-26.3.zlib"
    target.write_bytes(zlib.compress(("\n".join(kept) + "\n").encode(), 9))
    print(f"Recorded {len(lines)} placements of Minecraft 26.3, kept {len(kept)}")


if __name__ == "__main__":
    main()
