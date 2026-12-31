import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import zipfile
import zlib

from generate import ROOT, BUNDLE_SHA1, SERVER_SHA256, checked_hash

STATES = 35723


def tags(server):
    """The members of every block tag that decides what stands where."""
    with zipfile.ZipFile(server) as archive:
        prefix = "data/minecraft/tags/block/"

        def members(name):
            found = set()
            for value in json.loads(archive.read(f"{prefix}{name}.json"))["values"]:
                value = value if isinstance(value, str) else value["id"]
                if value.startswith("#"):
                    found |= members(value.removeprefix("#minecraft:"))
                else:
                    found.add(value.removeprefix("minecraft:"))
            return found

        names = [name[len(prefix):-5] for name in archive.namelist()
                 if name.startswith(prefix) and name.endswith(".json")]
        wanted = [name for name in names
                  if name.startswith(("supports_", "support_override_", "cannot_support_", "causes_",
                                   "mineable/", "incorrect_for_", "sword_", "shears_"))
                  or name in ("walls", "fences", "wool", "wooden_fences", "leaves", "logs", "all_hanging_signs",
                              "wall_hanging_signs", "unstable_bottom_center", "wall_post_override",
                              "shulker_boxes", "overrides_mushroom_light_requirement", "rails")
                  or name.endswith("_teleport_to")]
        return {name: sorted(members(name)) for name in sorted(wanted)}


def main():
    parser = argparse.ArgumentParser(description="Export what Minecraft 26.3 blocks can stand on")
    parser.add_argument("--data", type=Path, default=ROOT / ".cache/vanilla/26.3")
    parser.add_argument("--java", default="java")
    parser.add_argument("--javac", default="javac")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = args.data.resolve()
    server = data / "versions/26.3/server-26.3.jar"
    checked_hash(data / "server.jar", "sha1", BUNDLE_SHA1)
    checked_hash(server, "sha256", SERVER_SHA256)
    source = Path(__file__).resolve().with_name("SupportFacts.java")
    with tempfile.TemporaryDirectory(prefix="zerqon-support-") as directory:
        stage = Path(directory)
        paths = [stage, server, *sorted((data / "libraries").rglob("*.jar"))]
        classpath = os.pathsep.join(map(str, paths))
        subprocess.run([args.javac, "--release", "25", "-cp", classpath, "-d", directory, source],
                       cwd=stage, check=True)
        subprocess.run([args.java, "-cp", classpath, "SupportFacts", "states.bin", "blocks.txt"],
                       cwd=stage, check=True)
        states = (stage / "states.bin").read_bytes()
        blocks = (stage / "blocks.txt").read_text(encoding="utf-8")
    if len(states) != STATES * 4:
        raise ValueError("Unexpected block state count")
    # Lines of blocks, an empty line, then lines of tags.
    text = blocks + "\n" + "".join(f"{name} {' '.join(values)}\n" for name, values in tags(server).items())
    result = states + text.encode()
    target = ROOT / "crates/zerqon-blocks/assets/support-26.3.zlib"
    if args.check:
        if zlib.decompress(target.read_bytes()) != result:
            raise ValueError("Support data differs from the official server")
    else:
        target.write_bytes(zlib.compress(result, 9))
    print(f"Checked {len(result)} bytes of Minecraft 26.3 support data")


if __name__ == "__main__":
    main()
