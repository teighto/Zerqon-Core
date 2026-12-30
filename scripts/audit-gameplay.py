"""Compare local Zerqon command names and registry probes with Minecraft Java 26.3."""

import argparse
import asyncio
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / 'tools/gameplay-audit'
OUTPUT = ROOT / 'target/validation/gameplay-audit'


def read(path):
    return json.loads(path.read_text(encoding='utf-8'))


def check(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def compare(reference, observed):
    reference, observed = set(reference), set(observed)
    check(reference and observed, 'Empty reference or probe result')
    return {
        'reference': len(reference),
        'observed': len(observed),
        'common': len(reference & observed),
        'supported_names': sorted(reference & observed),
        'missing_names': sorted(reference - observed),
        'other_names': sorted(observed - reference),
    }


def vanilla_data(jar, stage, java):
    # Use the pinned bundle's manifest, not arbitrary JARs found on the class path.
    classpath = []
    with zipfile.ZipFile(jar) as bundle:
        for group in ('versions', 'libraries'):
            lines = bundle.read(f'META-INF/{group}.list').decode('utf-8').splitlines()
            for line in lines:
                digest, _, name = line.split('\t')
                body = bundle.read(f'META-INF/{group}/{name}')
                check(hashlib.sha256(body).hexdigest() == digest, f'Bundle mismatch: {name}')
                relative = f'entry-{len(classpath)}.jar'
                (stage / relative).write_bytes(body)
                classpath.append(relative)
    subprocess.run([java, '-cp', os.pathsep.join(classpath), TOOLS / 'GameplayFacts.java', 'facts.json'],
                   cwd=stage, check=True, timeout=120)
    return read(stage / 'facts.json')


def native_data(data, stage, recipes):
    source = stage / 'recipes.json'
    source.write_text(json.dumps(recipes, ensure_ascii=False), encoding='utf-8')
    result = subprocess.run(
        ['cargo', 'run', '--quiet', '--frozen', '--example', 'gameplay_audit', '--', data, source],
        cwd=ROOT, check=True, stdout=subprocess.PIPE)
    return json.loads(result.stdout)


def inputs(data, prepare):
    manifest = read(data / 'prepared.json')
    check(prepare['verified_file'](data / 'server.jar', prepare['SERVER_SHA1']), 'Wrong 26.3 server bundle')
    check(prepare['reusable_report_paths'](data, manifest), 'Invalid or missing prepared 26.3 reports')
    assets = data / 'data'
    identity = prepare['recipe_identity'](assets)
    check(all(manifest.get(k) == v for k, v in identity.items()), 'Recipe manifest mismatch')
    recipes = {}
    for path in prepare['recipe_paths'](assets):
        namespace, folder, name = path.relative_to(assets).as_posix().split('/', 2)
        check(folder == 'recipe' and name.endswith('.json'), 'Unexpected recipe path')
        recipes[namespace + ':' + name[:-5]] = read(path)
    return manifest, recipes


async def console_probe(args, native):
    fixture = runpy.run_path(str(ROOT / 'scripts/test-public-beta.py'))
    with fixture['temporary_server'](args) as (command, root, env):
        (root / 'server.properties').write_text(
            'server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\ngamemode=survival\n'
            'view-distance=1\nlevel-type=flat\nlevel-seed=42\n', encoding='ascii')
        (root / 'server.settings').write_text(
            'update_check=false\nspawn_mobs=false\njava_plugins=false\nauto_download_runtime=false\n',
            encoding='ascii')
        digest = sha256(command[0])
        async with fixture['listening'](command, root, env) as (_, expect, _):
            help_text = await expect('Commands: ', 'help')
            for alias in ('/help', '?'):
                check(await expect('Commands: ', alias) == help_text, f'Unexpected help for {alias}')
            roots = set(re.findall(r'/([a-z0-9_-]+)', help_text))
            code = (ROOT / 'src/runtime/commands.rs').read_text(encoding='utf-8')
            table = code.split('pub const BUILTINS:', 1)[1].split('];', 1)[0]
            declared = set(re.findall(r'builtin\(\s*"([a-z0-9_-]+)"', table))
            check(roots == declared, f'Binary and source command lists differ: {sorted(roots ^ declared)}')
            summoned = []
            for index, key in enumerate([*native['mobs'], 'minecraft:tnt', 'minecraft:lightning_bolt']):
                await expect('Summoned new ', f'summon {key} {index + 2}.5 64 1.5')
                summoned.append(key)
            await expect('Killed ', 'kill @e')
            hint = await expect('Supported entities: ', 'summon missing_type')
            advertised = {'minecraft:' + key.strip() for key in hint.split(',')}
            check(advertised == set(summoned), f'Wrong summon hint: {sorted(advertised ^ set(summoned))}')
            await expect('There are 0 of a max of', 'list')
            await expect('Saved the game', 'save-all')
    return roots, summoned, digest


def summary(data, vanilla, native, recipes, roots, summoned):
    reports = data / 'generated/reports'
    registry = read(reports / 'registries.json')
    check(set(vanilla['types']) == set(registry['minecraft:entity_type']['entries']),
          'Entity registry differs from the Java bundle')
    menu_ids = registry['minecraft:menu']['entries']
    menu_source = (ROOT / 'src/menus.rs').read_text(encoding='utf-8')
    constructor = menu_source.split('let (key, title) = match &kind {', 1)[1].split('Ok(Self {', 1)[0]
    # Match the returned (registry key, title) pairs, excluding block-name conditions.
    menus = set(re.findall(r'\(\s*"(minecraft:[a-z0-9_]+)"\s*,', constructor)) & set(menu_ids)
    source = (ROOT / 'src/game_data.rs').read_text(encoding='utf-8')
    biomes = {'minecraft:' + name for name in re.findall(r'\bbiome\("(?:minecraft:)?([a-z0-9_]+)"\)', source)}
    sync = read(data / 'registries-sync.json')['registries']
    reference = {item['id'] for group in sync if group['name'] == 'minecraft:worldgen/biome'
                 for item in group['entries']}
    crop_tag = read(data / 'data/minecraft/tags/block/crops.json')['values']
    egg_types = {read(path)['components']['minecraft:entity_data']['id']
                 for path in (reports / 'minecraft/components/item').glob('*_spawn_egg.json')}
    matched = set().union(*(set(ids) for ids in native['books'].values()))
    legacy_books = {'2x2', '3x3', 'Furnace', 'BlastFurnace', 'Smoker', 'Stonecutter'}
    legacy = set().union(*(set(native['books'][name]) for name in legacy_books))
    placed = {k for k, result in native['placements'].items() if result == 'accepted'}
    return {
        'command_roots_dedicated': compare(vanilla['commands']['DEDICATED'], roots),
        'command_roots_all_modes': compare(vanilla['commands']['ALL'], roots),
        'summonable_entity_types': compare(vanilla['summonable'], summoned),
        'summonable_entities_with_default_attributes': compare(vanilla['attributes'], native['mobs']),
        'mob_names_compared_with_spawn_egg_types': compare(egg_types, native['mobs']),
        'open_menu_keys_in_source': compare(menu_ids, menus),
        'biome_ids_in_generator_palettes': compare(reference, biomes),
        'crop_tag_and_farming': compare(crop_tag, native['crops']),
        'recipes_compiled_by_grids_furnaces_and_stonecutter': compare(recipes, legacy),
        'recipes_compiled_by_all_books': compare(recipes, matched),
        'book_sizes': {k: len(v) for k, v in native['books'].items()},
        'uncompiled_recipe_types': Counter(v['type'] for k, v in recipes.items() if k not in matched),
        'dry_stone_top_placement_plan': compare(native['placements'], placed),
        'item_registry': len(registry['minecraft:item']['entries']),
        'native_items': native['items'],
        'block_states': sum(len(v['states']) for v in read(reports / 'blocks.json').values()),
        'native_block_states': native['block_states'],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    binary = 'zerqon.exe' if os.name == 'nt' else 'zerqon'
    parser.add_argument('--exe', type=Path, default=ROOT / 'target/debug' / binary)
    parser.add_argument('--data', type=Path, default=ROOT / '.cache/vanilla/26.3')
    parser.add_argument('--eula', type=Path, required=True, help='Previously accepted test eula.txt')
    parser.add_argument('--java', default='java', help='Java 25 JDK launcher')
    parser.add_argument('--output', type=Path, default=OUTPUT / 'coverage.json')
    args = parser.parse_args()
    sys.dont_write_bytecode = True
    for key in ('exe', 'data', 'eula'):
        setattr(args, key, getattr(args, key).resolve(strict=True))
    check('eula=true' in args.eula.read_text(encoding='utf-8-sig').splitlines(),
          'Expected a previously accepted test EULA')
    prepare = runpy.run_path(str(ROOT / 'scripts/prepare-data.py'))
    manifest, recipes = inputs(args.data, prepare)
    with tempfile.TemporaryDirectory(prefix='zerqon-audit-') as name:
        stage = Path(name)
        vanilla = vanilla_data(args.data / 'server.jar', stage, args.java)
        native = native_data(args.data, stage, recipes)
    roots, summoned, digest = asyncio.run(console_probe(args, native))
    result = summary(args.data, vanilla, native, recipes, roots, summoned)
    result.update(version=manifest['version'], protocol=manifest['protocol'], tested_exe_sha256=digest,
                  scope='Name overlap, compiled recipes and a dry stone placement probe only. '
                        'Matching command names do not verify syntax, permissions or gameplay parity.')
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.NamedTemporaryFile('w', encoding='utf-8', dir=args.output.parent,
                                     delete=False) as target:
        json.dump(result, target, indent=2, sort_keys=True)
        target.write('\n')
    os.replace(target.name, args.output)
    for key, entry in result.items():
        if isinstance(entry, dict) and 'common' in entry:
            print(f"{key}: {entry['common']}/{entry['reference']}")
    print('Missing dedicated command names:', ', '.join(result['command_roots_dedicated']['missing_names']))
    print('Report:', args.output)


if __name__ == '__main__':
    main()
