"""Exercise a deferred-library single build in a fresh loopback-only directory."""

import argparse
import asyncio
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import shutil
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


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--exe', type=Path, required=True)
    parser.add_argument('--eula', type=Path, required=True, help='An existing accepted test EULA')
    parser.add_argument('--server-jar', type=Path, default=ROOT / '.cache/vanilla/26.3/server.jar')
    args = parser.parse_args()
    check('eula=true' in args.eula.read_text(encoding='utf-8-sig').splitlines(), 'Missing accepted test EULA')
    with args.server_jar.open('rb') as stream:
        check(hashlib.file_digest(stream, 'sha1').hexdigest() == '33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c', 'Unexpected server JAR')
    with tempfile.TemporaryDirectory(prefix='single-test-', dir=ROOT / 'target') as temp:
        folder = Path(temp)
        binary = folder / 'zerqon.exe'
        shutil.copyfile(args.exe, binary)
        sizes = {'executable': binary.stat().st_size}
        subprocess.run([binary, '--init', '--directory', folder], cwd=folder, check=True, timeout=30)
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
        check({p.relative_to(folder / 'libraries').as_posix() for p in jars} == expected,
              'Unexpected Java library set')
        for jar in jars:
            check(jar.read_bytes() == (ROOT / jar.relative_to(folder)).read_bytes(), f'Mismatched {jar.name}')
        check([f.read_bytes() for f in (settings, props)] == initial, 'Server settings were replaced')
        sizes.update(with_plugin=footprint(folder), library_bytes=sum(p.stat().st_size for p in jars),
                     jar_count=len(jars), cache_bytes=footprint(data), world_bytes=footprint(folder / 'worlds'))
        print(json.dumps(sizes))


if __name__ == '__main__':
    asyncio.run(main())
