"""Public beta settings on loopback. Native 26.3 login ends before authentication."""

import argparse
import asyncio
from contextlib import asynccontextmanager, contextmanager
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib
import uuid


ROOT = Path(__file__).resolve().parents[1]
HOST = '127.0.0.1'
MOTD = 'Zerqon beta loopback'
TEST_PROFILE = {'name': 'BetaProbe', 'uuid': '00000000-0000-4000-8000-000000000001'}
spec = importlib.util.spec_from_file_location('wire', ROOT / 'scripts/load-test.py')
wire = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(wire)


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def handshake(port, login):
    packet = b'\x00' + wire.varint(777) + wire.string(HOST) + struct.pack('>HB', port, 2 if login else 1)
    return wire.encode_frame(packet, None)


async def probe(port, login, header=b'', motd=MOTD):
    async with asyncio.timeout(12):
        reader, writer = await asyncio.open_connection(HOST, port)
        metrics = wire.Metrics()
        try:
            request = b'\x00'
            if login:
                request += wire.string(TEST_PROFILE['name']) + uuid.UUID(TEST_PROFILE['uuid']).bytes
            writer.write(header + handshake(port, login) + wire.encode_frame(request, None))
            await writer.drain()
            reply = wire.Cursor(await wire.read_frame(reader, None, metrics))
            if login:
                check(reply.varint() == 1 and reply.string(20) == '', 'expected online encryption request')
                size = reply.varint()
                check(0 < size <= 512, 'invalid key length')
                reply.take(size)
                check(reply.varint() == 4, 'invalid challenge length')
                reply.take(4)
                check(reply.rest() == b'\x01', 'server did not request session authentication')
                # Do not reply, establish encryption or contact account/session services.
                return
            check(reply.varint() == 0, 'expected status response')
            status = json.loads(reply.string())
            check(not reply.rest() and status['version'] == {'name': '26.3', 'protocol': 777}, 'wrong native version')
            check(status['description'] == {'text': motd}, 'wrong MOTD component')
            check(status['players']['online'] == 0 and status['players']['max'] == 10, 'wrong player count')
            ping = b'\x01' + struct.pack('>q', 20261220)
            writer.write(wire.encode_frame(ping, None))
            await writer.drain()
            check(await wire.read_frame(reader, None, metrics) == ping, 'wrong pong')
        finally:
            writer.close()
            await writer.wait_closed()


@asynccontextmanager
async def listening(command, root, env):
    subprocess.run([*command, '--check-config'], cwd=root, env=env, check=True, timeout=30)
    process = await asyncio.create_subprocess_exec(
        *command, cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    lines = []

    async def expect(marker, text=None):
        if text:
            process.stdin.write((text + '\n').encode())
            await process.stdin.drain()
        try:
            async with asyncio.timeout(10 if text else 90):
                while raw := await process.stdout.readline():
                    line = raw.decode('utf-8', 'replace').rstrip()
                    lines.append(line)
                    if marker in line:
                        return line.partition(marker)[2]
        except TimeoutError as error:
            raise RuntimeError(f'Timeout waiting for {marker!r}: {lines[-4:]}') from error
        raise RuntimeError(f'Server exited before {marker!r}: {lines[-4:]}')

    try:
        port = int(await expect('Listening on 127.0.0.1:'))
        check(0 < port <= 65535, 'missing local TCP port')
        yield port, expect, lines
    finally:
        if process.returncode is None:
            try:
                tail, _ = await asyncio.wait_for(process.communicate(b'stop\n'), timeout=45)
                lines.extend(tail.decode('utf-8', 'replace').splitlines())
            except asyncio.TimeoutError:
                process.kill()
                await process.wait()
                raise
    check(process.returncode == 0 and any('Stopped cleanly' in line for line in lines), 'unclean stop')


async def run(command, root, env, restricted, motd):
    async with listening(command, root, env) as (port, expect, lines):
        expected = '1 whitelisted player(s): BetaProbe' if restricted else '0 whitelisted player(s):'
        await expect('There are ' + expected, 'whitelist list')
        await probe(port, False, motd=motd)
        await probe(port, True)
        await expect('There are 0 of a max of', 'list')
        await probe(port, False, motd=motd)
        if not restricted:
            await expect('Whitelist is now turned on', 'whitelist on')
    check(not any('Player joined' in line or 'Offline mode:' in line for line in lines), 'unexpected admission')
    print(f'white-list={str(restricted).lower()} | {expected} | status + pong 0/10 twice | '
          'online request, client closed before authentication | stop OK')


def arguments(description):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument('--exe', type=Path, required=True)
    parser.add_argument('--eula', type=Path, required=True, help='Existing accepted test EULA')
    parser.add_argument('--data', type=Path, default=ROOT / '.cache/vanilla/26.3')
    return parser.parse_args()


@contextmanager
def temporary_server(args, public=False):
    check('eula=true' in args.eula.read_text(encoding='utf-8-sig').splitlines(), 'Missing accepted test EULA')
    data = args.data.resolve(strict=True)
    check((data / 'prepared.json').is_file(), 'Prepared 26.3 cache required')
    with (data / 'server.jar').open('rb') as stream:
        check(hashlib.file_digest(stream, 'sha1').hexdigest() == '33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c',
              'Expected pinned local 26.3 server bundle')
    work = ROOT / 'target/validation/public-auth'
    work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='beta-', dir=work) as temp:
        root = Path(temp) / 'server'
        binary = Path(temp) / args.exe.name
        shutil.copy2(args.exe, binary)
        with binary.open('rb') as stream:
            print('SHA-256', hashlib.file_digest(stream, 'sha256').hexdigest(), flush=True)
        # Keep server-created locks and any bootstrap writes out of the source cache.
        local_data = Path(temp) / 'data'
        shutil.copytree(data, local_data, ignore=shutil.ignore_patterns('logs', 'prepare.lock'))
        env = {k: v for k, v in os.environ.items() if k.upper() in ('SYSTEMROOT', 'WINDIR', 'PATH', 'LANG', 'LC_ALL')}
        env.update({k: temp for k in ('TMP', 'TEMP', 'HOME', 'USERPROFILE')})
        command = [binary, '--directory', root, '--data', local_data, '--no-color']
        initialize = [binary, '--directory', root, '--init-public-beta' if public else '--init']
        subprocess.run(initialize, cwd=temp, env=env, stdin=subprocess.DEVNULL, check=True, timeout=30)
        if public:
            files = [root / name for name in ('server.properties', 'server.settings', 'eula.txt')]
            check('eula=true' not in files[2].read_text(encoding='utf-8-sig').splitlines(),
                  'profile accepted the EULA without the operator')
            marker = root / 'existing-user-data.txt'
            marker.write_text('keep this fixture', encoding='ascii')
            files.append(marker)
            original = [path.read_bytes() for path in files]
            repeated = subprocess.run(initialize, cwd=temp, env=env, stdin=subprocess.DEVNULL,
                                      capture_output=True, timeout=30)
            check(repeated.returncode == 1 and b'requires a new --directory' in repeated.stderr,
                  'profile did not reject an existing directory')
            check(original == [path.read_bytes() for path in files], 'profile changed existing files')
        shutil.copyfile(args.eula, root / 'eula.txt')
        yield command, root, env


def properties(path):
    return dict(line.split('=', 1) for line in path.read_text(encoding='utf-8').splitlines()
                if line.strip() and not line.startswith(('#', '!')))


def isolate(root):
    props, settings = root / 'server.properties', root / 'server.settings'
    generated = properties(props)
    expected = {'server-ip': '0.0.0.0', 'server-port': '25565', 'online-mode': 'true', 'white-list': 'false',
                'enforce-whitelist': 'true', 'gamemode': 'survival', 'max-players': '10',
                'view-distance': '4', 'level-type': 'normal'}
    for key, value in expected.items():
        check(generated.get(key) == value, f'wrong generated property: {key}')
    options = tomllib.loads(settings.read_text(encoding='utf-8'))
    check(options.get('trusted_proxies') == [] and options.get('chunk_cache_capacity') == 1024,
          'unexpected initial trusted proxies or cache capacity')
    for key, value in {'allow_java_clients': True, 'allow_horizon_clients': False,
                       'java_plugins': False, 'spawn_mobs': True, 'proxy_protocol': False}.items():
        check(options.get(key) is value, f'wrong generated setting: {key}')
    print('Public beta profile verified. Re-initialization refused and existing files preserved.')

    def replace(path, values):
        lines = path.read_text(encoding='utf-8').splitlines()
        for i, line in enumerate(lines):
            key = line.partition('=')[0].strip()
            if key in values:
                lines[i] = f'{key}={values.pop(key)}'
        check(not values, f'missing generated options: {list(values)}')
        path.write_text('\n'.join(lines) + '\n', encoding='utf-8')

    # Never run the generated external listener. Keep every gameplay setting intact.
    replace(props, {'server-ip': HOST, 'server-port': '0'})
    replace(settings, {'auto_download_runtime': 'false', 'update_check': 'false'})
    safe = properties(props)
    check(safe['server-ip'] == HOST and safe['server-port'] == '0', 'loopback override failed')
    return generated['motd']


async def main():
    with temporary_server(arguments(__doc__), public=True) as (command, root, env):
        props = root / 'server.properties'
        motd = isolate(root)
        for restricted in (False, True):
            if restricted:
                (root / 'whitelist.json').write_text(json.dumps([TEST_PROFILE]), encoding='ascii')
            check(f'white-list={str(restricted).lower()}' in props.read_text().splitlines(),
                  'whitelist setting was not persisted')
            await run(command, root, env, restricted, motd)
        check(json.loads((root / 'whitelist.json').read_text()) == [TEST_PROFILE], 'whitelist changed')
        print('PASS: public profile on loopback and whitelist reload on restart. No account login tested.')


if __name__ == '__main__':
    asyncio.run(main())
