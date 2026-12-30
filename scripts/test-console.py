"""Verify stdin commands, client-visible changes and a clean restart in a temporary server."""

import argparse
import asyncio
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import struct
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('wire', ROOT / 'scripts/load-test.py')
wire = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wire)
BUILTINS = set('help version list tps tpsbar plugins worldborder time spark weather difficulty gamemode defaultgamemode '
               'clear gamerule spawnpoint setworldspawn give item givebook xp experience effect enchant damage title '
               'tellraw playsound stopsound attribute dialog fetchprofile advancement recipe forceload locate place rotate ride swing loot particle spectate summon setblock fill fillbiome msg tell w me say '
               'tp teleport kill execute clone spreadplayers scoreboard team tag trigger teammsg tm bossbar data '
               'function return schedule datapack reload random stopwatch transfer setidletimeout tick seed kick ban '
               'ban-ip pardon pardon-ip banlist whitelist op deop save-all save-off save-on stop'.split())
PLAYER = 'ZLoad263_00'
DESTINATION = (4.5, 64.0, 3.5)


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def component(body):
    """The component of a system chat packet as Python values."""
    cursor = wire.Cursor(body)
    numbers = {1: '>b', 2: '>h', 3: '>i', 4: '>q', 5: '>f', 6: '>d'}

    def read(kind):
        if kind in numbers:
            return struct.unpack(numbers[kind], cursor.take(struct.calcsize(numbers[kind])))[0]
        if kind == 8:
            return bytes(cursor.take(read(2))).decode('utf-8', 'replace')
        if kind == 9:
            inner = read(1)
            return [read(inner) for _ in range(read(3))]
        check(kind == 10, f'unexpected NBT type {kind} in a chat component')
        fields = {}
        while inner := read(1):
            name = read(8)
            fields[name] = read(inner)
        return fields

    value = read(read(1))
    # Only the flag for the line above the hotbar follows.
    check(cursor.rest() in (b'\0', b'\1'), 'unexpected end of a chat packet')
    return value


def plain(value):
    """The words of a component, without its styles and events."""
    if isinstance(value, list):
        return ''.join(map(plain, value))
    if isinstance(value, dict):
        return ''.join(plain(value.get(key, '')) for key in ('text', 'translate', 'with', 'extra', ''))
    return str(value)


def copied(value):
    """Everything that a click on some part of the component copies."""
    if isinstance(value, list):
        return [text for part in value for text in copied(part)]
    if not isinstance(value, dict):
        return []
    click = value.get('click_event', {})
    own = [click['value']] if click.get('action') == 'copy_to_clipboard' else []
    return own + [text for key, part in value.items() if key != 'click_event' for text in copied(part)]


class ConsoleClient(wire.Client):
    def __init__(self, port):
        opts = wire.parse_args(['--port', str(port), '--clients', '1', '--scenario', 'idle'])
        super().__init__(opts, 0, {'names': {PLAYER}})
        self.abilities = None
        self.items = []
        self.messages = asyncio.Queue(maxsize=64)

    async def handle_play(self, kind, body):
        await super().handle_play(kind, body)
        if kind == 65:
            self.abilities = body[0]
        elif kind == 124:
            self.messages.put_nowait(component(body))
        elif kind == 18:
            # Only plain stacks are expected in this controlled test inventory.
            cursor = wire.Cursor(body)
            check(cursor.varint() == 0, 'unexpected open menu')
            cursor.varint()
            check(cursor.varint() == 46, 'unexpected player inventory size')
            items = []
            for slot in range(46):
                count = cursor.varint()
                if count:
                    items.append((slot, cursor.varint(), count))
                    check(cursor.varint() == 0 and cursor.varint() == 0, 'unexpected item components')
            check(cursor.varint() == 0 and not cursor.rest(), 'unexpected cursor or trailing bytes')
            self.items = items

    async def expect(self, condition, message):
        try:
            async with asyncio.timeout(8):
                while not condition():
                    check(not self.disconnect and not self.failure, self.disconnect or self.failure)
                    await asyncio.sleep(.01)
        except TimeoutError as error:
            raise RuntimeError(message) from error

    async def seed(self, expected):
        await self.send(7, wire.string('seed'))
        async with asyncio.timeout(8):
            while expected not in plain(message := await self.messages.get()):
                pass
        return message


def install_alias_fixture(source, plugins):
    # Reuse the repository's own compiled test class with a dedicated descriptor.
    # The original fixture JAR stays untouched.
    with zipfile.ZipFile(source) as fixture, zipfile.ZipFile(plugins / 'aliases.jar', 'x') as out:
        for name in fixture.namelist():
            if name.startswith('io/github/teighto/zerqon/fixtures/PaperProbe') and name.endswith('.class'):
                out.writestr(name, fixture.read(name))
        out.writestr('config.yml', 'greeting: alias-fixture\n')
        out.writestr('plugin.yml',
                     "name: AliasProbe\nversion: '1'\napi-version: '26.3'\n"
                     "main: io.github.teighto.zerqon.fixtures.PaperProbe\n"
                     "commands:\n  probe:\n    aliases: [ver, pl, mspt]\n")


async def session(binary, root, data, restart, aliases=False):
    process = await asyncio.create_subprocess_exec(
        binary, '--directory', root, '--data', data, '--no-color', cwd=root,
        env={**os.environ, 'RUST_LOG': 'info'}, stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
    lines = []
    client = None

    async def expect(marker, timeout=12):
        try:
            async with asyncio.timeout(timeout):
                while raw := await process.stdout.readline():
                    line = raw.decode('utf-8', 'replace').rstrip()
                    lines.append(line)
                    if marker in line:
                        return line.partition(marker)[2]
        except TimeoutError as error:
            raise RuntimeError(f'Timeout waiting for {marker!r}: {lines[-5:]}') from error
        raise RuntimeError(f'Server exited before {marker!r}: {lines[-5:]}')

    async def command(text, marker):
        process.stdin.write((text + '\n').encode())
        await process.stdin.drain()
        suffix = await expect(marker)
        print(f'{text} -> {marker}{suffix}', flush=True)
        return suffix

    try:
        port = int(await expect('Listening on 127.0.0.1:', 90))
        # The checks below know the exact spawn.
        await command('gamerule respawn_radius 0', 'respawn_radius')
        check(any('Loaded Java plugin plugin=hello' in line for line in lines), f'Hello plugin missing: {lines[-12:]}')
        await command('list', 'There are 0 of a max of')
        client = ConsoleClient(port)
        await client.join()
        check(client.joined and client.chunks == 9, f'Play join failed: {client.failure}')
        await command('/list', f'players online: {PLAYER}')
        if restart:
            check(client.position == DESTINATION, f'Lost position: {client.position}')
            check(client.items == [(36, 1, 3)], f'Lost inventory: {client.items}')
            check(client.abilities == 0x0d, f'Lost creative abilities: {client.abilities}')
            await client.seed('you do not have permission')
            if aliases:
                for alias in ('ver', 'pl', 'mspt'):
                    output = await command(alias, 'alias-fixture:')
                    check(output.endswith(':CONSOLE:' + alias), f'plugin lost ownership of {alias}')
        else:
            help_text = await command('help', 'Commands: ')
            check(help_text == await command('/help', 'Commands: '), 'help aliases disagree')
            check(help_text == await command('?', 'Commands: '), 'console question mark does not show help')
            for name in ('tp', 'teleport'):
                check(f'/{name} <player> <x> <y> <z>' in help_text, f'missing console usage for {name}')
            names = set(re.findall(r'/([a-z-]+)', help_text))
            check(names == BUILTINS, f'Unexpected builtin help: {names ^ BUILTINS}')
            version = await command('version', 'Zerqon ')
            check('(MC: 26.3)' in version, 'unexpected server version')
            check(version == await command('/ver', 'Zerqon '), 'ver alias reported a different version')
            await command('plugins', 'Plugins (1): hello')
            await command('pl', 'Plugins (1): hello')
            await command('jhello', 'Hello, CONSOLE! This plugin uses the Zerqon Java API.')
            snapshot = await command('jserver', 'Minecraft 26.3 | Players 1/5 | Tick ')
            check(int(snapshot) >= 0, 'invalid native tick')
            await command('spark profiler status', 'Native profiler is idle.')
            await command('time query daytime', 'daytime: ')
            await command('gamemode flying ' + PLAYER, 'Use survival, creative, adventure or spectator')
            for unsupported in ('not_a_real_command', 'paper version'):
                await command(unsupported, 'Unknown command')
            await command('ver hello', 'hello is enabled')
            await command('tp 4 64 3', 'An entity is required to run this command here')
            await command(f'give {PLAYER} stone 0', 'Integer must not be less than 1, found 0')
            await client.seed('you do not have permission')
            await command('op ' + PLAYER, f'Made {PLAYER} a server operator')
            ops = json.loads((root / 'ops.json').read_text(encoding='utf-8'))
            check(len(ops) == 1 and ops[0]['name'] == PLAYER and ops[0]['level'] == 4, 'op was not persisted')
            message = await client.seed('Seed: [42]')
            check(copied(message) == ['42'], f'a click does not copy the seed: {message}')
            await command('deop ' + PLAYER, f'Made {PLAYER} no longer a server operator')
            check(not json.loads((root / 'ops.json').read_text(encoding='utf-8')), 'deop was not persisted')
            await client.seed('you do not have permission')
            check(client.abilities == 0 and not client.items, 'expected clean survival player')
            await command('gamemode creative ' + PLAYER, f"Set {PLAYER}'s game mode to Creative Mode")
            await client.expect(lambda: client.abilities == 0x0d, 'creative abilities missing')
            await command(f'give {PLAYER} stone 3', f'Gave 3 stone to {PLAYER}')
            await client.expect(lambda: client.items == [(36, 1, 3)], 'three stone missing in hotbar')
            await command(f'tp {PLAYER} 4.5 64 3.5', f'Teleported {PLAYER} to 4.500000, 64.000000, 3.500000')
            await client.expect(lambda: client.position == DESTINATION, 'teleport not received')
            await command('save-all', 'Saved the game')
            stats = await command('tps', 'TPS from last 1m, 5m, 15m: ')
            check(re.fullmatch(r'(\d+\.\d, ){2}\d+\.\d', stats.strip()), f'missing tick metrics: {stats}')
            await command('/mspt', 'Server tick times (avg/min/max) from last 5s, 10s, 1m:')
            health = await command('spark health', 'p50/p95/p99')
            check('mean ms' in health, 'missing tick diagnostics')
        check(not client.disconnect, client.disconnect)
        await client.close()
        await expect(f'Player left player={PLAYER}')
        await command('jserver', 'Minecraft 26.3 | Players 0/5 | Tick ')
    finally:
        if client and not client.closed:
            await client.close()
        if process.returncode is None:
            try:
                tail, _ = await asyncio.wait_for(process.communicate(b'stop\n'), timeout=45)
                lines.extend(tail.decode('utf-8', 'replace').splitlines())
            except asyncio.TimeoutError:
                process.kill()
                await process.wait()
                raise
    check(process.returncode == 0 and any('Stopped cleanly' in line for line in lines),
          f'Unclean shutdown: {lines[-5:]}')
    print('stop -> clean exit')


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--exe', type=Path, default=ROOT / 'target/release' /
                        ('zerqon.exe' if os.name == 'nt' else 'zerqon'))
    parser.add_argument('--eula', type=Path, required=True, help='An existing accepted test EULA')
    parser.add_argument('--data', type=Path, default=ROOT / '.cache/vanilla/26.3')
    parser.add_argument('--plugin', type=Path, default=ROOT / 'dist/hello-java-plugin-0.0.1.jar')
    parser.add_argument('--alias-fixture', type=Path, help='Built project PaperProbe JAR for a plugin conflict test')
    args = parser.parse_args()
    check('eula=true' in args.eula.read_text(encoding='utf-8-sig').splitlines(), 'Missing accepted test EULA')
    data = args.data.resolve(strict=True)
    check((data / 'prepared.json').is_file(), 'Run scripts/prepare-data.py first')
    with tempfile.TemporaryDirectory(prefix='zerqon-console-') as name:
        root = Path(name)
        binary = root / args.exe.name
        shutil.copy2(args.exe, binary)
        with binary.open('rb') as stream:
            print('SHA-256', hashlib.file_digest(stream, 'sha256').hexdigest())
        shutil.copyfile(args.eula, root / 'eula.txt')
        shutil.copytree(ROOT / 'libraries', root / 'libraries')
        plugins = root / 'plugins/java-plugins'
        plugins.mkdir(parents=True)
        shutil.copyfile(args.plugin, plugins / 'hello.jar')
        (root / 'server.properties').write_text(
            'server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nlevel-type=flat\nlevel-seed=42\n'
            'max-players=5\nview-distance=1\ngamemode=survival\nnetwork-compression-threshold=256\n', encoding='ascii')
        (root / 'server.settings').write_text(
            'java_plugins=true\nupdate_check=false\nspawn_mobs=false\nauto_download_runtime=false\n', encoding='ascii')
        await session(binary, root, data, False)
        if args.alias_fixture:
            install_alias_fixture(args.alias_fixture, plugins)
        await session(binary, root, data, True, aliases=bool(args.alias_fixture))
    print(f'PASS: {len(BUILTINS)} builtins listed, Java commands, permissions, inventory, gamemode, teleport and restart')


if __name__ == '__main__':
    asyncio.run(main())
