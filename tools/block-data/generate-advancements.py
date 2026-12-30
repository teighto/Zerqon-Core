import argparse
import json
from pathlib import Path
import zipfile
import zlib

from generate import ROOT, BUNDLE_SHA1, SERVER_SHA256, checked_hash

FOLDER = "data/minecraft/advancement/"


def main():
    parser = argparse.ArgumentParser(description="Pack the advancements of Minecraft 26.3")
    parser.add_argument("--data", type=Path, default=ROOT / ".cache/vanilla/26.3")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = args.data.resolve()
    server = data / "versions/26.3/server-26.3.jar"
    checked_hash(data / "server.jar", "sha1", BUNDLE_SHA1)
    checked_hash(server, "sha256", SERVER_SHA256)
    advancements, texts = {}, {}
    with zipfile.ZipFile(server) as archive:
        words = json.loads(archive.read("assets/minecraft/lang/en_us.json"))
        for name in sorted(archive.namelist()):
            if name.startswith(FOLDER) and name.endswith(".json"):
                advancement = json.loads(archive.read(name))
                advancements["minecraft:" + name[len(FOLDER):-5]] = advancement
                key = advancement.get("display", {}).get("title", {}).get("translate")
                if key:
                    texts[key] = words[key]
    result = json.dumps({"advancements": advancements, "texts": texts}, separators=(",", ":"), sort_keys=True).encode()
    target = ROOT / "crates/zerqon-blocks/assets/advancements-26.3.json.zlib"
    if args.check:
        if zlib.decompress(target.read_bytes()) != result:
            raise ValueError("Advancements differ from the official server")
    else:
        target.write_bytes(zlib.compress(result, 9))
    print(f"Checked {len(advancements)} advancements of Minecraft 26.3")


if __name__ == "__main__":
    main()
