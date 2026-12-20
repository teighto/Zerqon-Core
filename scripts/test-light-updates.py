"""Loopback regression for 26.3 light updates, chunk delivery and restart.

Run after cargo build and data preparation. Starts a private, temporary flat
world twice and edits it through the server console. No existing world is used.
"""

import argparse
import asyncio
import importlib.util
import os
from pathlib import Path
import struct
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('zerqon_client', ROOT / 'scripts/load-test.py')
wire = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wire)


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def decode_light(view):
    masks = [int.from_bytes(view.take(view.varint()), 'little') for _ in range(4)]
    layers = []
    for populated, empty in zip(masks[:2], masks[2:]):
        check(not (populated & empty) and (populated | empty) < (1 << 26), 'invalid light masks')
        check(view.varint() == populated.bit_count(), 'wrong light array count')
        data = {}
        for section in range(26):
            if populated & (1 << section):
                check(view.varint() == 2048, 'wrong light array length')
                data[section] = view.take(2048)
            elif empty & (1 << section):
                data[section] = bytes(2048)
        layers.append(data)
    check(not view.rest(), 'trailing light bytes')
    return layers


def level(layers, x, y, z):
    section, local = divmod(y + 64, 16)
    index = local * 256 + z * 16 + x
    return (layers[section + 1][index // 2] >> (4 * (index % 2))) & 15


class LightClient(wire.Client):
    def __init__(self, port):
        args = wire.parse_args(['--port', str(port), '--clients', '1', '--scenario', 'idle'])
        super().__init__(args, 0, {'names': {'ZLoad263_00'}})
        self.chunks_ready = asyncio.Event()
        self.lights = {}
        self.updates = asyncio.Queue(maxsize=128)
        self.batch_after_teleport = asyncio.Event()
        self.edit_columns = []

    async def handle_play(self, kind, body):
        await super().handle_play(kind, body)
        view = wire.Cursor(body)
        if kind == 11 and self.batches == 2:
            self.batch_after_teleport.set()
        if kind == 8:
            x, _, z = wire.unpack_position(view.take(8))
            self.edit_columns.append((x // 16, z // 16))
        if kind == 86:
            section = int.from_bytes(view.take(8), 'big', signed=True)
            z = (section >> 20) & 0x3fffff
            self.edit_columns.append((section >> 42, z - (1 << 22) if z >= 1 << 21 else z))
        if kind == 46:
            column = struct.unpack('>ii', view.take(8))
            for _ in range(view.varint()):
                view.varint()
                view.take(view.varint() * 8)
            view.take(view.varint())
            check(view.varint() == 0, 'unexpected block entity in flat test world')
            self.lights[column] = decode_light(view)
            if len(self.lights) == 9:
                self.chunks_ready.set()
        elif kind == 49:
            column = (view.varint(), view.varint())
            layers = decode_light(view)
            check(column in self.lights, f'light update outside loaded chunks: {column}')
            for old, update in zip(self.lights[column], layers):
                old.update(update)
            self.updates.put_nowait(column)

    async def edit(self, process, command):
        process.stdin.write((command + '\n').encode())
        await process.stdin.drain()
        # Both columns must receive their own update, including negative X.
        waiting = {(-1, 0), (0, 0)}
        async with asyncio.timeout(10):
            while waiting:
                waiting.discard(await self.updates.get())

    def verify_torch(self, lit):
        west = self.lights[-1, 0][1]
        east = self.lights[0, 0][1]
        observed = [level(west, 15, 79, 8), level(east, 0, 79, 8), level(east, 0, 80, 8)]
        check(observed == ([14, 13, 12] if lit else [0, 0, 0]), f'torch levels: {observed}')

    async def verify_teleport(self, process):
        process.stdin.write(f'tp {self.name} 4096 64 0\n'.encode())
        await process.stdin.drain()
        await asyncio.wait_for(self.batch_after_teleport.wait(), timeout=20)
        check((256, 0) in self.loaded and (0, 0) not in self.loaded, 'chunk view after teleport')
        self.edit_columns.clear()
        # A local update after both distant edits fences the ordered outbound queue.
        process.stdin.write(b'setblock 0 90 8 stone\nfill 1 90 8 2 90 8 stone\n'
                            b'fill 4098 90 8 4099 90 8 stone\nsetblock 4096 79 8 torch\n')
        await process.stdin.drain()
        async with asyncio.timeout(12):
            while level(self.lights[256, 0][1], 0, 79, 8) != 14:
                await self.updates.get()
        check(self.edit_columns == [(256, 0), (256, 0)], f'wrong columns after teleport: {self.edit_columns}')


async def session(exe, data, directory, restart):
    process = await asyncio.create_subprocess_exec(
        str(exe), '--directory', str(directory), '--data', str(data), '--no-color',
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT,
        cwd=directory, env={**os.environ, 'RUST_LOG': 'info'},
    )
    client = drain = None
    try:
        async with asyncio.timeout(45):
            while line := await process.stdout.readline():
                if b'Listening on ' in line:
                    port = int(line.rsplit(b':', 1)[1])
                    break
            else:
                raise RuntimeError('server exited before listening')
        drain = asyncio.create_task(process.stdout.read())
        client = LightClient(port)
        await client.join()
        check(client.joined, client.failure)
        await asyncio.wait_for(client.chunks_ready.wait(), timeout=20)
        client.verify_torch(restart)
        if restart:
            await client.edit(process, 'fill -1 79 8 -1 79 8 air')
            client.verify_torch(False)
            await client.edit(process, 'fill -2 82 6 2 82 10 stone')
            check(level(client.lights[0, 0][0], 0, 81, 8) == 12, 'roof shadow')
            await client.edit(process, 'fill -2 82 6 2 82 10 air')
            check(level(client.lights[0, 0][0], 0, 81, 8) == 15, 'skylight restoration')
            await client.edit(process, 'fill 7 64 7 9 79 9 stone')
            await client.edit(process, 'fill 8 64 8 8 79 8 air')
            sky = client.lights[0, 0][0]
            check(level(sky, 8, 64, 8) == 15, 'skylight in open shaft')
            await client.edit(process, 'setblock 8 80 8 stone_slab')
            check(level(sky, 8, 80, 8) == 15 and level(sky, 8, 64, 8) == 0, 'slab face shadow')
            await client.edit(process, 'setblock 8 80 8 glass')
            check(level(sky, 8, 64, 8) == 15, 'transparent shaft cover')
            await client.verify_teleport(process)
        else:
            await client.edit(process, 'setblock -1 79 8 torch')
            client.verify_torch(True)
        check(not client.disconnect, client.disconnect)
    finally:
        if client:
            await client.close()
        if process.returncode is None:
            process.stdin.write(b'stop\n')
            try:
                await asyncio.wait_for(process.wait(), timeout=30)
            except asyncio.TimeoutError:
                process.kill()
                await process.wait()
                raise
        if drain:
            await drain
    check(process.returncode == 0, f'server exited with code {process.returncode}')


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    binary = 'zerqon.exe' if os.name == 'nt' else 'zerqon'
    parser.add_argument('--exe', type=Path, default=ROOT / 'target/debug' / binary)
    parser.add_argument('--data', type=Path, default=ROOT / '.cache/vanilla/26.3')
    args = parser.parse_args()
    exe, data = args.exe.resolve(strict=True), args.data.resolve(strict=True)
    check((data / 'prepared.json').is_file(), 'prepare the 26.3 server data first')
    with tempfile.TemporaryDirectory(prefix='zerqon-light-') as name:
        directory = Path(name)
        subprocess.run([exe, '--init', '--directory', directory], cwd=directory, check=True, timeout=30)
        (directory / 'eula.txt').write_text('eula=true\n', encoding='utf-8')
        (directory / 'server.properties').write_text(
            'server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nlevel-type=flat\n'
            'view-distance=1\nnetwork-compression-threshold=256\n', encoding='utf-8')
        (directory / 'server.settings').write_text(
            'update_check=false\njava_plugins=false\nspawn_mobs=false\n', encoding='utf-8')
        for restart in [False, True]:
            await session(exe, data, directory, restart)
    print('Light verification passed: TCP, torch, restart, removal, roof shadow, skylight restoration, slab, glass and teleport.')


if __name__ == '__main__':
    asyncio.run(main())
