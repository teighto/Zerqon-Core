"""Loopback-only PROXY v1/v2 fixture for a disposable native Zerqon instance."""

import asyncio
from contextlib import suppress
import importlib.util
from ipaddress import ip_address
import json
from pathlib import Path
import struct
import sys
import time


spec = importlib.util.spec_from_file_location('beta', Path(__file__).with_name('test-public-beta.py'))
beta = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(beta)
wire, check = beta.wire, beta.check
SIGNATURE = b'\r\n\r\n\0\r\nQUIT\n'


def v2(command, family, payload=b''):
    return SIGNATURE + struct.pack('>BBH', command, family, len(payload)) + payload


def cases(port):
    # Addresses appear only in fixture data. TCP always goes to the local test server.
    for version, source, dest in [(4, '192.0.2.11', '192.0.2.1'), (6, '2001:db8::11', '2001:db8::1')]:
        line = f'PROXY TCP{version} {source} {dest} 32100 {port}\r\n'.encode('ascii')
        yield f'v1 TCP{version}', line, source
    yield 'v1 UNKNOWN', b'PROXY UNKNOWN\r\n', beta.HOST
    for family, source, dest in [(0x11, '198.51.100.22', '198.51.100.1'), (0x21, '2001:db8::22', '2001:db8::1')]:
        pair = ip_address(source).packed + ip_address(dest).packed + struct.pack('>HH', 32100, port)
        tlv = struct.pack('>BH', 0x04, 4) + b'test'  # PP2_TYPE_NOOP
        yield f'v2 IPv{ip_address(source).version} STREAM + TLV', v2(0x21, family, pair + tlv), source
    yield 'v2 LOCAL', v2(0x20, 0), beta.HOST
    yield 'v2 PROXY UNSPEC', v2(0x21, 0), beta.HOST


async def rejected(port, payload, *, timed=False):
    # Refusal to open the local port is a setup failure, never a successful rejection.
    reader, writer = await asyncio.wait_for(asyncio.open_connection(beta.HOST, port), timeout=5)
    started = time.monotonic()
    try:
        async with asyncio.timeout(8):
            try:
                writer.write(payload)
                await writer.drain()
                check(await reader.read(1) == b'', 'unexpected response to rejected connection')
            except (ConnectionResetError, ConnectionAbortedError, BrokenPipeError):
                # Windows can report a TCP reset instead of EOF on a rejected header.
                pass
        elapsed = time.monotonic() - started
        if timed:
            check(4.5 <= elapsed <= 7.5, f'expected a 5-second header deadline, got {elapsed:.3f}s')
            print(f'Partial header closed in {elapsed:.3f}s')
    finally:
        writer.close()
        with suppress(ConnectionResetError, ConnectionAbortedError, BrokenPipeError):
            await asyncio.wait_for(writer.wait_closed(), 3)


class ProxyClient(wire.Client):
    def __init__(self, port, index, header):
        opts = wire.parse_args(['--port', str(port), '--clients', '1', '--scenario', 'idle'])
        super().__init__(opts, 0, {'names': {f'ProxyProbe{index}'}})
        self.name = f'ProxyProbe{index}'
        self.header = header

    async def open_connection(self):
        reader, writer = await super().open_connection()
        # Also exercise a split header, independent of status's single write.
        writer.write(self.header[:3])
        await writer.drain()
        await asyncio.sleep(.02)
        writer.write(self.header[3:])
        return reader, writer


async def verify_address(port, expect, lines, root, index, header, address):
    client = ProxyClient(port, index, header)
    try:
        await client.join()
        check(client.joined and client.chunks == 9 and client.threshold == 256,
              f'Play join failed: {client.failure}, chunks={client.chunks}')
        await expect(f'players online: {client.name}', 'list')
        await expect(f'Banned IP {address}; disconnected 1 player(s)', f'ban-ip {client.name} proxy-fixture')
        bans = json.loads((root / 'banned-ips.json').read_text(encoding='utf-8'))
        check([entry['ip'] for entry in bans] == [address], f'wrong IP for {client.name}')
        await asyncio.wait_for(client.stop.wait(), timeout=8)
        check(client.disconnect and 'proxy-fixture' in client.disconnect, 'missing IP-ban disconnect reason')
    finally:
        await client.close()
    left = f'Player left player={client.name}'
    if not any(left in line for line in lines):
        await expect(left)
    await expect('There are 0 of a max of', 'list')
    await expect(f'Unbanned IP {address}', f'pardon-ip {address}')
    check(json.loads((root / 'banned-ips.json').read_text(encoding='utf-8')) == [], 'IP ban was not removed')


def status_request(port):
    return beta.handshake(port, False) + wire.encode_frame(b'\x00', None)


async def main():
    with beta.temporary_server(beta.arguments(__doc__)) as (command, root, env):
        (root / 'server.properties').write_text(
            f'server-ip={beta.HOST}\nserver-port=0\nmotd={beta.MOTD}\nonline-mode=false\nwhite-list=false\n'
            'gamemode=survival\nview-distance=1\nlevel-type=flat\nlevel-seed=42\nmax-players=10\n'
            'network-compression-threshold=256\n', encoding='ascii')
        for trusted in ('127.0.0.1/32', '192.0.2.0/24'):
            (root / 'server.settings').write_text(
                f'proxy_protocol=true\ntrusted_proxies=["{trusted}"]\nallow_java_clients=true\n'
                'allow_horizon_clients=false\nspawn_mobs=false\njava_plugins=false\n'
                'auto_download_runtime=false\nupdate_check=false\n', encoding='ascii')
            async with beta.listening(command, root, env) as (port, expect, lines):
                if trusted == '127.0.0.1/32':
                    await rejected(port, status_request(port))
                    await rejected(port, b'PRO', timed=True)
                    for index, (label, header, address) in enumerate(cases(port)):
                        await beta.probe(port, False, header)
                        await verify_address(port, expect, lines, root, index, header, address)
                        print(f'{label}: status, pong, Play, ban-ip, pardon-ip -> {address}', flush=True)
                else:
                    for _, header, _ in cases(port):
                        await rejected(port, header + status_request(port))
                    await expect('There are 0 of a max of', 'list')
                    print('Untrusted transport rejected for every header')
    print('PASS: strict PROXY v1/v2, timeout, address propagation, untrusted peer and clean shutdown')


if __name__ == '__main__':
    asyncio.run(main())
