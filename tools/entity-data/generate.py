import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "block-data"))
from generate import ROOT, BUNDLE_SHA1, SERVER_SHA256, checked_hash  # noqa: E402

NUMBERS = ("width height eye health speed follow damage armor grip step safe_fall shove").split()


def pascal(name):
    return "".join(part.capitalize() for part in name.split("_"))


def number(text):
    value = repr(float(f"{float(text):.6g}"))
    return value


def shouting(name):
    out = ""
    for index, letter in enumerate(name):
        if letter.isupper() and index and not name[index - 1].isupper():
            out += "_"
        out += letter.upper()
    return out


def kinds(facts, sounds, titles):
    mobs = [line.split() for line in facts if line.startswith("mob ")]
    lines = ["// Written by tools/entity-data/generate.py from the official 26.3 server.",
             "use super::kind::{Category, Facts};",
             "use serde::{Deserialize, Serialize};",
             "",
             "#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]",
             '#[serde(rename_all = "snake_case")]',
             "#[repr(u8)]",
             "pub enum MobKind {"]
    lines += [f"    {pascal(mob[1])}," for mob in mobs]
    lines += ["}", "", "impl MobKind {", f"    pub const ALL: [Self; {len(mobs)}] = ["]
    lines += [f"        Self::{pascal(mob[1])}," for mob in mobs]
    lines += ["    ];", "}", "", f"pub(crate) static FACTS: [Facts; {len(mobs)}] = ["]
    for mob in mobs:
        name = mob[1]
        lines.append("    Facts {")
        lines.append(f'        name: "minecraft:{name}",')
        lines.append(f'        title: "{titles[f"entity.minecraft.{name}"]}",')
        lines.append(f"        category: Category::{pascal(mob[2])},")
        lines.append(f"        fireproof: {mob[3]},")
        lines.append(f'        ambient: {str(f"minecraft:entity.{name}.ambient" in sounds).lower()},')
        lines.append(f'        steps: {str(f"minecraft:entity.{name}.step" in sounds).lower()},')
        lines += [f"        {key}: {number(value)}," for key, value in zip(NUMBERS, mob[4:], strict=True)]
        lines.append("    },")
    return "\n".join([*lines, "];", ""])


def fields(facts):
    lines = ["//! The numbers and types of the synchronized fields of entities.",
             "// Written by tools/entity-data/generate.py from the official 26.3 server.",
             "#![allow(dead_code)]",
             "",
             "/// The index of a field and the number of its serializer.",
             "pub(crate) type Field = (u8, u8);",
             ""]
    seen = {}
    for line in facts:
        if line.startswith("field "):
            _, owner, name, index, serializer = line.split()
            name = name.removeprefix("DATA_").removesuffix("_ID").removeprefix("ID_")
            key = f"{shouting(owner)}_{name}"
            if key in seen:
                raise ValueError(f"Two fields are called {key}")
            seen[key] = f"pub(crate) const {key}: Field = ({index}, {serializer});"
    return "\n".join([*lines, *(seen[key] for key in sorted(seen)), ""])


def spawns(archive):
    result = {}
    for name in sorted(archive.namelist()):
        prefix = "data/minecraft/worldgen/biome/"
        if not name.startswith(prefix) or not name.endswith(".json"):
            continue
        biome = json.loads(archive.read(name))
        spawns = biome.get("attributes", {}).get("minecraft:gameplay/natural_mob_spawns", {})
        spawns = spawns.get("argument", spawns)
        table = {}
        for category, entries in spawns.get("spawns_by_category", {}).items():
            rows = []
            for entry in entries:
                count = entry["count"]
                low, high = ((count, count) if isinstance(count, int)
                             else (count["min_inclusive"], count["max_inclusive"]))
                rows.append([entry["type"].removeprefix("minecraft:"), entry["weight"], low, high])
            if rows:
                table[category] = rows
        result[name.removeprefix(prefix).removesuffix(".json")] = table
    return json.dumps(result, separators=(",", ":"), sort_keys=True) + "\n"


def trades(archive):
    """The goods of villagers, with every tag written out."""
    def members(kind, name):
        found = []
        for value in json.loads(archive.read(f"data/minecraft/tags/{kind}/{name}.json"))["values"]:
            value = value if isinstance(value, str) else value["id"]
            found += members(kind, value.removeprefix("#minecraft:")) if value.startswith("#") else [value]
        return sorted(set(found))

    def tagged(kind, value):
        return members(kind, value.removeprefix("#minecraft:")) if isinstance(value, str) and value[0] == "#" else value

    def stack(value):
        item = [value["id"], value.get("count", 1)]
        if "components" in value:
            potion = value["components"].pop("minecraft:potion_contents")["potion"]
            if value["components"]:
                raise ValueError("A trade wants an unknown component")
            item.append(potion)
        return item

    kept = {"id", "levels", "number_of_dyes", "effects", "type"}
    result = {}
    prefix = "data/minecraft/villager_trade/"
    for name in archive.namelist():
        if not name.startswith(prefix) or not name.endswith(".json"):
            continue
        trade = json.loads(archive.read(name))
        changes = trade.get("given_item_modifier", [])
        row = {"wants": stack(trade["wants"]), "gives": stack(trade["gives"]),
               "uses": trade.get("max_uses", 4), "xp": trade.get("xp", 1),
               "rate": round(trade["reputation_discount"] * 1000), "change": []}
        if "additional_wants" in trade:
            row["also"] = stack(trade["additional_wants"])
        for change in changes if isinstance(changes, list) else [changes]:
            kind = change["type"].removeprefix("minecraft:")
            if kind == "filtered":  # Throws away what the change before it left as it was.
                continue
            if kind == "exploration_map":
                kept_keys = kept | {"destination", "decoration", "search_radius"}
            else:
                kept_keys = kept
            new = {key: value for key, value in change.items() if key in kept_keys}
            if "options" in change:
                new["options"] = tagged("potion" if kind == "set_random_potion" else "enchantment",
                                        change["options"])
            row["change"].append(new)
        if "double_trade_price_enchantments" in trade:
            row["double"] = tagged("enchantment", trade["double_trade_price_enchantments"])
        if "merchant_predicate" in trade:
            homes = trade["merchant_predicate"]["predicate"]["minecraft:predicates"]["minecraft:villager/variant"]
            row["homes"] = homes if isinstance(homes, list) else [homes]
        result[name.removeprefix(prefix).removesuffix(".json")] = row
    sets = {}
    prefix = "data/minecraft/trade_set/"
    for name in archive.namelist():
        if name.startswith(prefix) and name.endswith(".json"):
            table = json.loads(archive.read(name))
            offers = [trade.removeprefix("minecraft:") for trade in tagged("villager_trade", table["trades"])]
            sets[name.removeprefix(prefix).removesuffix(".json")] = [table["amount"], offers]
    return json.dumps({"sets": sets, "trades": result}, separators=(",", ":"), sort_keys=True) + "\n"


def main():
    parser = argparse.ArgumentParser(description="Export what Minecraft 26.3 knows about its mobs")
    parser.add_argument("--data", type=Path, default=ROOT / ".cache/vanilla/26.3")
    parser.add_argument("--java", default="java")
    parser.add_argument("--javac", default="javac")
    parser.add_argument("--rustfmt", default="rustfmt")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = args.data.resolve()
    server = data / "versions/26.3/server-26.3.jar"
    checked_hash(data / "server.jar", "sha1", BUNDLE_SHA1)
    checked_hash(server, "sha256", SERVER_SHA256)
    registries = json.loads((data / "generated/reports/registries.json").read_text(encoding="utf-8"))
    sounds = registries["minecraft:sound_event"]["entries"]
    source = Path(__file__).resolve().with_name("MobFacts.java")
    with tempfile.TemporaryDirectory(prefix="zerqon-mobs-") as directory:
        stage = Path(directory)
        classpath = os.pathsep.join(map(str, [stage, server, *sorted((data / "libraries").rglob("*.jar"))]))
        subprocess.run([args.javac, "--release", "25", "-cp", classpath, "-d", directory, source],
                       cwd=stage, check=True)
        subprocess.run([args.java, "-cp", classpath, "MobFacts", "facts.txt"], cwd=stage, check=True,
                       stdout=subprocess.DEVNULL)
        facts = (stage / "facts.txt").read_text(encoding="utf-8").splitlines()
        with zipfile.ZipFile(server) as archive:
            titles = json.loads(archive.read("assets/minecraft/lang/en_us.json"))
            results = {
                "crates/zerqon-entities/src/kinds.rs": kinds(facts, sounds, titles),
                "src/entity_fields.rs": fields(facts),
                "src/assets/spawns-26.3.json": spawns(archive),
                "src/assets/trades-26.3.json": trades(archive),
            }
        for name, text in results.items():
            if name.endswith(".rs"):
                path = stage / Path(name).name
                path.write_text(text, encoding="utf-8", newline="\n")
                subprocess.run([args.rustfmt, "--edition", "2024", "--config", "skip_children=true", path],
                               cwd=stage, check=False, stderr=subprocess.DEVNULL)
                results[name] = path.read_text(encoding="utf-8").replace("\r\n", "\n")
    for name, text in results.items():
        target = ROOT / name
        if args.check:
            if target.read_text(encoding="utf-8").replace("\r\n", "\n") != text:
                raise ValueError(f"{name} differs from the official server")
        else:
            target.write_text(text, encoding="utf-8", newline="\n")
    print(f"Checked {sum(line.startswith('mob ') for line in facts)} kinds of Minecraft 26.3 mobs")


if __name__ == "__main__":
    main()
