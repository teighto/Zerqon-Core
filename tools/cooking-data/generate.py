"""Export fuel values from the checksum-pinned original Minecraft server."""
import argparse
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent


def number(archive, kind, value, fast, depth=0):
    if depth > 16:
        raise ValueError('Fuel provider recursion exceeds limit')
    if type(value) in (int, float):
        return value
    if isinstance(value, str):
        namespace, path = value.split(':')
        if namespace != 'minecraft' or not path.startswith('cooking/') or '..' in path:
            raise ValueError('Unexpected fuel provider reference')
        return number(archive, kind, json.loads(archive.read(f'data/{namespace}/context_{kind}_provider/{path}.json')), fast, depth + 1)
    if value['type'] == 'minecraft:conditional' and value['condition'] == 'minecraft:block/fast_cooking':
        return number(archive, kind, value['on_true' if fast else 'on_false'], fast, depth + 1)
    if value['type'] == 'minecraft:div':
        left = number(archive, kind, value['left'], fast, depth + 1)
        right = number(archive, kind, value['right'], fast, depth + 1)
        return left // right if kind == 'int' else left / right
    raise ValueError('Unsupported fuel provider')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--java', default='java')
    parser.add_argument('--javac', default='javac')
    parser.add_argument('--data', type=Path, default=ROOT / '.cache/vanilla/26.3')
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    source = runpy.run_path(str(ROOT / 'tools/crafting-data/generate.py'))
    server, libraries = source['checked_inputs'](args.data)
    classpath = os.pathsep.join(map(str, [server, *libraries]))
    with tempfile.TemporaryDirectory(prefix='zerqon-fuels-') as temporary:
        temporary = Path(temporary)
        java_sources = [ROOT / 'tools/crafting-data/CraftingDataExporter.java', ROOT / 'tools/crafting-data/CraftingRecipeOracle.java', HERE / 'FuelExporter.java']
        subprocess.run([args.javac, '--release', '25', '-cp', classpath, '-d', str(temporary), *map(str, java_sources)], check=True, timeout=120)
        output = temporary / 'raw.json'
        subprocess.run([args.java, '-Xmx512M', '-cp', os.pathsep.join([str(temporary), classpath]), 'FuelExporter', str(output)], check=True, timeout=120)
        rows = json.loads(output.read_bytes())
    if len(rows) != 347:
        raise ValueError('Unexpected Minecraft 26.3 fuel count')
    fuels = {}
    with zipfile.ZipFile(server) as archive:
        condition = json.loads(archive.read('data/minecraft/predicate/block/fast_cooking.json'))
        assert condition == {'type': 'minecraft:match_block', 'blocks': ['minecraft:smoker', 'minecraft:blast_furnace']}
        for key, value in sorted(rows.items()):
            fuels[key] = [[number(archive, 'int', value['burn_time'], fast), number(archive, 'float', value['speed_multiplier'], fast)] for fast in (False, True)]
            for ticks, speed in fuels[key]:
                if type(ticks) != int or not 1 <= ticks <= 32767 or not 0 < speed <= 64:
                    raise ValueError('Invalid fuel duration or speed')
    facts = {'schema': 1, 'minecraft': '26.3', 'protocol': 777, 'server_sha256': source['SERVER_SHA256'], 'fuels': fuels}
    encoded = (json.dumps(facts, separators=(',', ':'), ensure_ascii=True) + '\n').encode()
    destination = HERE / '26.3.json'
    if args.check:
        assert destination.read_bytes() == encoded, 'Fuel facts differ from original server'
    else:
        destination.write_bytes(encoded)
    print(f'Verified {len(fuels)} original cooking fuels')


if __name__ == '__main__':
    main()
