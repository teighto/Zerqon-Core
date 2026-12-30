import argparse
import json
from pathlib import Path
import zipfile
import zlib

from generate import ROOT, BUNDLE_SHA1, SERVER_SHA256, checked_hash

TABLES = "data/minecraft/loot_table/"


def main():
    parser = argparse.ArgumentParser(description="Pack the loot tables of Minecraft 26.3")
    parser.add_argument("--data", type=Path, default=ROOT / ".cache/vanilla/26.3")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = args.data.resolve()
    server = data / "versions/26.3/server-26.3.jar"
    checked_hash(data / "server.jar", "sha1", BUNDLE_SHA1)
    checked_hash(server, "sha256", SERVER_SHA256)
    tags = {}
    with zipfile.ZipFile(server) as archive:
        def members(kind, name):
            found = set()
            for value in json.loads(archive.read(f"data/minecraft/tags/{kind}/{name}.json"))["values"]:
                value = value if isinstance(value, str) else value["id"]
                if value.startswith("#"):
                    found |= members(kind, value.removeprefix("#minecraft:"))
                else:
                    found.add(value)
            return found

        def visit(value):
            """Keep the tags of the items and enchantments that the tables name."""
            if isinstance(value, dict):
                for key, kind in (("items", "item"), ("name", "item"), ("options", "enchantment"),
                                  ("options", "instrument"), ("enchantments", "enchantment")):
                    name = value.get(key)
                    if isinstance(name, str) and name.startswith("#"):
                        path = name.removeprefix("#minecraft:")
                        if f"data/minecraft/tags/{kind}/{path}.json" in archive.namelist():
                            tags[name] = sorted(members(kind, path))
                for child in value.values():
                    visit(child)
            elif isinstance(value, list):
                for child in value:
                    visit(child)

        tables = {}
        for name in sorted(archive.namelist()):
            if name.startswith(TABLES) and name.endswith(".json"):
                table = json.loads(archive.read(name))
                table.pop("random_sequence", None)
                visit(table)
                tables[name[len(TABLES):-5]] = table
    result = json.dumps({"tables": tables, "tags": tags}, separators=(",", ":"), sort_keys=True).encode()
    target = ROOT / "crates/zerqon-blocks/assets/loot-26.3.json.zlib"
    if args.check:
        if zlib.decompress(target.read_bytes()) != result:
            raise ValueError("Loot tables differ from the official server")
    else:
        target.write_bytes(zlib.compress(result, 9))
    print(f"Checked {len(tables)} loot tables and {len(tags)} tags of Minecraft 26.3")


if __name__ == "__main__":
    main()
