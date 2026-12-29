"""Check a single executable, its license output and deferred libraries on loopback."""

import argparse
import asyncio
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / 'Cargo.toml').read_text(encoding='utf-8'))['workspace']['package']['version']
spec = importlib.util.spec_from_file_location('wire', ROOT / 'scripts/load-test.py')
wire = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wire)


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def footprint(root):
    return sum(p.stat().st_size for p in root.rglob('*') if p.is_file())


def check_licenses(binary):
    root = binary.parent

    def snapshot():
        return {p.relative_to(root): (p.stat().st_mtime_ns, hashlib.sha256(p.read_bytes()).digest()
                                     if p.is_file() else None) for p in root.rglob('*')}

    before = snapshot()
    result = subprocess.run([binary, '--licenses'], cwd=root, stdin=subprocess.DEVNULL,
                            capture_output=True, check=True, timeout=30)
    check(snapshot() == before, '--licenses changed files in the installation directory')
    notices = [
        ('LICENSE', b'GNU GENERAL PUBLIC LICENSE'),
        ('THIRD-PARTY-NOTICES.txt', b'Zerqon third-party licenses and notices'),
        ('PAPER-LICENSES.txt', b'Zerqon Paper compatibility dependencies: licenses and notices'),
    ]
    rest = result.stdout
    for index, (name, title) in enumerate(notices):
        header = f'=== {name} ===\n'.encode()
        check(rest.startswith(header) and rest.count(header) == 1, f'Missing or out-of-order {name}')
        rest = rest[len(header):]
        end = rest.index(f'=== {notices[index + 1][0]} ===\n'.encode()) if index + 1 < len(notices) else len(rest)
        body, rest = rest[:end], rest[end:]
        check(body.endswith(b'\n') and body.lstrip().startswith(title), f'Empty or invalid {name}')
        reference = ROOT / name if name == 'LICENSE' else ROOT / 'target/release-notices' / name
        if reference.is_file():
            check(body == reference.read_bytes() + b'\n', f'Incomplete or changed {name}')
    return len(result.stdout)


def check_layout(binary, *, initialized=False, plugin=False):
    root = binary.parent
    expected = {binary.name, 'eula.txt', 'server.properties', 'server.settings',
                'plugins', 'plugins/java-plugins', 'plugins/rust-plugins', 'config', 'logs', '.cache', 'libraries'}
    paths = {p.relative_to(root).as_posix() for p in root.rglob('*')}
    if initialized:
        check(paths == expected, f'Unexpected --init layout: {sorted(paths ^ expected)[:10]}')
    else:
        allowed = expected | {'worlds', 'usercache.json'}
        extra = {path.split('/', 1)[0] for path in paths} - allowed
        check(not extra, f'Unexpected top-level files: {sorted(extra)}')
    forbidden = {'license', 'readme', 'paper-licenses.txt', 'third-party-notices.txt', '.zerqon-bundle',
                 'scripts', 'docs', 'tools', 'crates'}
    suffixes = ('.md', '.py', '.ps1', '.sh', '.cmd', '.bat', '.cjs', '.js', '.png', '.svg', '.jpg', '.webp')
    for path in paths:
        name = path.rsplit('/', 1)[-1].lower()
        check(name not in forbidden and not name.startswith(('readme.', 'license.')) and
              not name.endswith(suffixes), f'Unexpected bundle output: {path}')
        if path.startswith('libraries/'):
            check(plugin and (path == 'libraries/paper' or path.endswith('.jar')), f'Unexpected library: {path}')


def check_defaults(folder):
    props = (folder / 'server.properties').read_text(encoding='utf-8')
    settings = dict(line.split('=', 1) for line in props.splitlines() if line and not line.startswith(('#', '!')))
    for key, value in {'server-ip': '127.0.0.1', 'server-port': '25565', 'online-mode': 'true',
                       'gamemode': 'creative', 'level-type': 'normal', 'max-players': '20',
                       'view-distance': '4', 'network-compression-threshold': '256',
                       'white-list': 'false', 'enforce-whitelist': 'false'}.items():
        check(settings.get(key) == value, f'Unexpected --init property: {key}')
    check('eula=false' in (folder / 'eula.txt').read_text(encoding='utf-8').splitlines(),
          '--init must leave EULA acceptance to the operator')


async def exercise(binary, folder, plugin):
    process = await asyncio.create_subprocess_exec(
        binary, '--directory', folder, '--no-color', cwd=folder,
        env={**os.environ, 'RUST_LOG': 'info'}, stdin=subprocess.PIPE,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    client = None
    lines = []

    async def expect(marker, seconds=15):
        try:
            async with asyncio.timeout(seconds):
                while raw := await process.stdout.readline():
                    line = raw.decode('utf-8', 'replace').rstrip()
                    lines.append(line)
                    if marker in line:
                        return line.split(marker, 1)[1]
        except TimeoutError as error:
            raise RuntimeError(f"Timeout waiting for {marker!r}: {lines[-3:]}") from error
        raise RuntimeError(f"Server stopped before {marker!r}: {lines[-3:]}")

    async def command(text, marker):
        process.stdin.write((text + '\n').encode())
        await process.stdin.drain()
        return await expect(marker)

    try:
        port = int(await expect('Listening on 127.0.0.1:', 240))
        options = wire.parse_args(['--port', str(port), '--clients', '1', '--scenario', 'idle'])
        client = wire.Client(options, 0, {'names': {'ZLoad263_00'}})
        await client.join()
        check(client.joined, f'Play join failed: {client.failure}')
        x, _, z = client.spawn
        expected = {(math.floor(x / 16) + dx, math.floor(z / 16) + dz)
                    for dx in range(-8, 9) for dz in range(-8, 9)}
        check(client.loaded == expected and client.chunks == 289, f'Unexpected view: {client.chunks} chunks')
        if plugin:
            await command('jhello', 'This plugin uses the Zerqon Java API.')
            await command('jserver', 'Players 1/')
        else:
            check(not list((folder / 'libraries').rglob('*.jar')), 'JARs extracted with no plugin')
        check_layout(binary, plugin=plugin)
        await client.close()
        check(client.closed and not client.close_error and not client.disconnect,
              f'Client disconnected: {client.disconnect or client.close_error}')
        await expect('Player left player=ZLoad263_00')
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
    check(process.returncode == 0 and any('Stopped cleanly' in s for s in lines), 'Unclean shutdown')
    check_layout(binary, plugin=plugin)


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--exe', type=Path, required=True)
    parser.add_argument('--eula', type=Path, required=True, help='An existing accepted test EULA')
    parser.add_argument('--server-jar', type=Path, default=ROOT / '.cache/vanilla/26.3/server.jar')
    args = parser.parse_args()
    check('eula=true' in args.eula.read_text(encoding='utf-8-sig').splitlines(), 'Missing accepted test EULA')
    with args.server_jar.open('rb') as stream:
        check(hashlib.file_digest(stream, 'sha1').hexdigest() == '33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c', 'Unexpected server JAR')
    source = args.exe.resolve(strict=True)
    (ROOT / 'target').mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='single-test-', dir=ROOT / 'target') as temp:
        folder = Path(temp)
        binary = folder / ('zerqon.exe' if os.name == 'nt' else 'zerqon')
        shutil.copyfile(source, binary)
        if os.name != 'nt':
            binary.chmod(binary.stat().st_mode | stat.S_IXUSR)
        sizes = {'executable': binary.stat().st_size, 'licenses_bytes': check_licenses(binary)}
        subprocess.run([binary, '--init', '--directory', folder], cwd=folder, check=True, timeout=30)
        check_layout(binary, initialized=True)
        check_defaults(folder)
        sizes['initialized'] = footprint(folder)
        check(not list((folder / 'libraries').rglob('*.jar')), 'Expected deferred mode')
        props = folder / 'server.properties'
        props.write_text('server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nlevel-type=normal\n'
                         'level-seed=42\nview-distance=8\nnetwork-compression-threshold=256\n', encoding='ascii')
        settings = folder / 'server.settings'
        settings.write_text('update_check=false\nspawn_mobs=true\njava_plugins=true\n'
                            'auto_download_runtime=false\nchunk_cache_capacity=1024\n', encoding='ascii')
        initial = [f.read_bytes() for f in (settings, props)]
        shutil.copyfile(args.eula, folder / 'eula.txt')
        data = folder / '.cache/vanilla/26.3'
        data.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(args.server_jar, data / 'server.jar')
        await exercise(binary, folder, False)
        sizes['normal_289_chunks'] = footprint(folder)
        check((folder / 'worlds/world/chunks.redb').is_file(), 'World storage was not created')
        plugin = folder / 'plugins/java-plugins/hello.jar'
        shutil.copyfile(ROOT / f'dist/hello-java-plugin-{VERSION}.jar', plugin)
        await exercise(binary, folder, True)
        jars = list((folder / 'libraries').rglob('*.jar'))
        dependencies = json.loads((ROOT / 'tools/paper-bridge/dependencies.lock.json').read_text(encoding='utf-8'))
        expected = {f"paper/{entry['file']}" for entry in dependencies['artifacts']}
        expected.update({'gson-2.13.2.jar', f'zerqon-java-api-{VERSION}.jar', f'zerqon-java-host-{VERSION}.jar',
                         f'paper/zerqon-paper-bridge-{VERSION}.jar'})
        check(len(jars) == 54 and {p.relative_to(folder / 'libraries').as_posix() for p in jars} == expected,
              'Unexpected Java library set')
        for jar in jars:
            check(jar.read_bytes() == (ROOT / jar.relative_to(folder)).read_bytes(), f'Mismatched {jar.name}')
        check([f.read_bytes() for f in (settings, props)] == initial, 'Server settings were replaced')
        sizes.update(with_plugin=footprint(folder), library_bytes=sum(p.stat().st_size for p in jars),
                     jar_count=len(jars), cache_bytes=footprint(data), world_bytes=footprint(folder / 'worlds'))
        print(json.dumps(sizes))


if __name__ == '__main__':
    asyncio.run(main())
