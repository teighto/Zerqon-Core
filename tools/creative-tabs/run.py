"""Send the Java 26.3 creative menu through an isolated Zerqon instance on loopback."""

import asyncio
import importlib.util
import os
from pathlib import Path
import struct
import subprocess
import sys
import time


ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('beta', ROOT / 'scripts/test-public-beta.py')
beta = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(beta)
wire, check = beta.wire, beta.check
COUNT = 2026 + 2  # creative tabs, then a custom star and rocket


class CreativeClient(wire.Client):
    def __init__(self, port):
        opts = wire.parse_args(['--host', beta.HOST, '--port', str(port), '--clients', '1', '--scenario', 'idle'])
        super().__init__(opts, 0, {'names': {'CreativeProbe'}})
        self.name = 'CreativeProbe'
        self.entity = None
        self.partial = []
        self.initial = None
        self.responses = asyncio.Queue()

    async def handle_play(self, kind, body):
        await super().handle_play(kind, body)
        if kind == 50:
            self.entity = struct.unpack_from('>i', body)[0]
        elif kind == 124 and b'Inventory action rejected' in body:
            self.responses.put_nowait(RuntimeError(wire.text_component(body)))
        elif kind == 18:
            if self.partial:
                raise ValueError('incomplete previous inventory update')
            self.partial = [body.hex()]
        elif kind == 107 and self.partial:
            if len(self.partial) != 1 or body != b'\x00':
                raise ValueError('unexpected held slot')
            self.partial.append(body.hex())
        elif kind == 104 and self.partial:
            if len(self.partial) != 2 or wire.Cursor(body).varint() != self.entity:
                raise ValueError('unexpected equipment or missing held slot')
            snapshot = [str(self.entity), *self.partial, body.hex()]
            self.partial = []
            if self.joined:
                self.responses.put_nowait(snapshot)
            else:
                self.initial = snapshot

    async def apply(self, name, request):
        check(not self.disconnect and self.responses.empty(), 'unexpected packets before ' + name)
        await self.send(57, bytes.fromhex(request))
        try:
            result = await asyncio.wait_for(self.responses.get(), 10)
        except TimeoutError as error:
            raise RuntimeError(f'Missing sync for {name}: {self.disconnect}') from error
        if isinstance(result, Exception):
            raise RuntimeError(f'{name}: {result}') from result
        return result


async def session(command, root, env, requests, capture, *, restart=False):
    async with beta.listening(command, root, env) as (port, expect, lines):
        client = CreativeClient(port)
        try:
            await client.join()
            check(client.joined and client.chunks == 9 and client.initial and client.threshold == 256,
                  f'Incomplete Play login: {client.failure}, {client.chunks} chunks')
            await expect(f'players online: {client.name}', 'list')
            if restart:
                # The last item has a multi-explosion component. Decode it again
                # after a complete server restart and login of the same player.
                capture.append([*requests[-1], *client.initial])
            else:
                latency = []
                started = time.monotonic()
                next_send = started
                for index, (name, packet) in enumerate(requests, 1):
                    # The connection admits 64 actions/s and inventory saves can
                    # enforce 32 changes/s. Do not retry or bypass any refusal.
                    await asyncio.sleep(max(0, next_send - time.monotonic()))
                    sent = time.monotonic()
                    next_send = sent + 1 / 28
                    snapshot = await client.apply(name, packet)
                    latency.append((time.monotonic() - sent) * 1000)
                    capture.append([name, packet, *snapshot])
                    if index % 500 == 0:
                        print(f'{index}/{COUNT} inventory snapshots', flush=True)
                check(client.metrics.sent['play:57'] == COUNT, 'unexpected request count')
                check(not client.disconnect and not client.partial and client.responses.empty(),
                      'unexpected connection state after final sync')
                stats = wire.latency_summary(latency)
                print(f'{COUNT} actions in {time.monotonic() - started:.2f} s, '
                      f'Keep Alive {client.keepalives}, sync latency ms median {stats["median"]:.2f}, '
                      f'p95 {stats["p95"]:.2f}, p99 {stats["p99"]:.2f}', flush=True)
        finally:
            await client.close()
        check(client.closed and not client.close_error, f'Client shutdown failed: {client.close_error}')
        left = f'Player left player={client.name}'
        if not any(left in line for line in lines):
            await expect(left)
        await expect('There are 0 of a max of', 'list')


def main():
    args = beta.arguments(__doc__)
    with beta.temporary_server(args) as (command, root, env):
        (root / 'server.properties').write_text(
            'server-ip=127.0.0.1\nserver-port=0\nmax-players=1\nonline-mode=false\ngamemode=creative\n'
            'view-distance=1\nlevel-type=flat\nlevel-seed=42\nnetwork-compression-threshold=256\n', encoding='ascii')
        (root / 'server.settings').write_text(
            'allow_java_clients=true\nallow_horizon_clients=false\nspawn_mobs=false\njava_plugins=false\n'
            'auto_download_runtime=false\nupdate_check=false\nnetwork_threads=2\nworld_threads=1\n', encoding='ascii')
        data = args.data.resolve()
        work = root.parent
        cp = os.pathsep.join(map(str, [work, data / 'versions/26.3/server-26.3.jar',
                                       *sorted((data / 'libraries').rglob('*.jar'))]))
        generate = work / 'creative.tsv'
        results = work / 'received.tsv'

        def execute(*args):
            subprocess.run(args, cwd=work, env=env, stdin=subprocess.DEVNULL, check=True, timeout=90)

        execute('javac', '-encoding', 'UTF-8', '--release', '25', '-classpath', cp, '-d', work,
                ROOT / 'tests/vanilla/PacketDecoder.java',
                ROOT / 'crates/zerqon-inventory/tests/CreativeTabsOracle.java',
                ROOT / 'tools/creative-tabs/VerifyCreativeSlots.java')
        execute('java', '-classpath', cp, 'CreativeTabsOracle', data, generate)
        requests = [row.split('\t') for row in generate.read_text(encoding='ascii').splitlines()]
        check(len(requests) == COUNT and len({row[1] for row in requests}) == COUNT, 'unexpected creative menu')
        capture = []
        asyncio.run(session(command, root, env, requests, capture))
        asyncio.run(session(command, root, env, requests, capture, restart=True))
        results.write_text(''.join('\t'.join(row) + '\n' for row in capture), encoding='ascii')
        execute('java', '-classpath', cp, 'VerifyCreativeSlots', data, results)


if __name__ == '__main__':
    main()
