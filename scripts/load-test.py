"""Bounded Minecraft 26.3 load test for an isolated offline Zerqon on loopback.

Uses only Python 3.11+ standard-library modules. Mixed mode runs idle, movement,
then creative place/break phases. It edits only initially empty cells above a
delivered flat stone/dirt/grass/bedrock surface and attempts to remove its blocks.
Use a disposable server directory: failed connections can leave test blocks or
saved players. The report measures this workload, not player capacity.

Server: online-mode=false, view-distance>=1, max-players>=client count. Disable
natural spawning for repeatable terrain tests. Use connection_throttle_ms=0
only in an isolated loopback test directory. No operator permissions needed.
Idle and crowd modes support up to 1000 logins. Crowd moves players in small
circles around spawn without inventory edits. Scenarios with dedicated lanes
remain limited to 64 clients.
Spread supports 1..5000 clients on a separate, pre-seeded loopback server.
It validates the full view of each player and the union of those views in
the server cache before moving groups of 20 on separate radial paths.
Set --view-distance to the server radius (1..8). With --require-mobs at least
one client must see a supported mob both before and after the warmup.
Spread records the primary world clock, up to two independent worker clocks,
and per-worker process CPU during movement, excluding login and teardown.
Example: python3 scripts/load-test.py --port 25570 --clients 16 --duration 60
Tests: python3 -m unittest discover -s scripts -p test_load_test.py
"""

import argparse
import asyncio
from collections import Counter
from datetime import datetime, timezone
import ipaddress
import json
import math
import os
from pathlib import Path
import platform
import re
import statistics
import struct
import sys
import time
import threading
import zlib

PROTOCOL = 777
MAX_FRAME = 2_097_151
MAX_CLIENTS = 64
MAX_SHARED_CLIENTS = 1000
MAX_SPREAD_CLIENTS = 5000
SPREAD_GROUP_SIZE = 20
# Protocol 777 entity type registry, restricted to zerqon_entities::MobKind::ALL.
MOB_TYPES = {26: 'chicken', 30: 'cow', 32: 'creeper', 42: 'enderman', 101: 'pig',
             114: 'sheep', 118: 'skeleton', 127: 'spider', 154: 'zombie', 158: 'zombified_piglin'}
MAX_VISIBLE_MOBS = 10_000
MIN_FREE_MIB = 2048
MAX_SECONDS = 600
MAX_SAMPLES = 2048
AIR = 0
STONE = 1
SAFE_GROUND = {1, 9, 10, 88}


class Cursor:
    def __init__(self, data):
        self.data = memoryview(data)
        self.offset = 0

    def take(self, size):
        if size < 0 or size > len(self.data) - self.offset:
            raise ValueError('truncated packet')
        start = self.offset
        self.offset += size
        return bytes(self.data[start:self.offset])

    def varint(self):
        result = 0
        for index in range(5):
            byte = self.take(1)[0]
            if index == 4 and byte & 0xf0:
                raise ValueError('VarInt overflow')
            result |= (byte & 127) << (index * 7)
            if not byte & 128:
                return result if result < 2**31 else result - 2**32
        raise ValueError('VarInt too long')

    def string(self, limit=32767):
        size = self.varint()
        if not 0 <= size <= limit * 3:
            raise ValueError('invalid string size')
        text = self.take(size).decode('utf-8')
        if len(text.encode('utf-16-be')) // 2 > limit:
            raise ValueError('string exceeds character limit')
        return text

    def rest(self):
        return self.take(len(self.data) - self.offset)


def varint(number):
    if not -(2**31) <= number < 2**31:
        raise ValueError('VarInt out of range')
    number &= 0xffffffff
    result = bytearray()
    while True:
        byte = number & 127
        number >>= 7
        result.append(byte | (128 if number else 0))
        if not number:
            return bytes(result)


def string(text):
    data = text.encode('utf-8')
    return varint(len(data)) + data


def pack_position(position):
    x, y, z = position
    return struct.pack('>Q', ((x & 0x3ffffff) << 38) | ((z & 0x3ffffff) << 12) | (y & 0xfff))


def unpack_position(data):
    value = struct.unpack('>Q', data)[0]
    x, y, z = value >> 38, value & 0xfff, (value >> 12) & 0x3ffffff
    return (x if x < 2**25 else x - 2**26,
            y if y < 2**11 else y - 2**12,
            z if z < 2**25 else z - 2**26)


def encode_frame(packet, threshold):
    if not 0 < len(packet) <= MAX_FRAME:
        raise ValueError('invalid packet size')
    if threshold is None:
        body = packet
    elif len(packet) >= threshold:
        body = varint(len(packet)) + zlib.compress(packet, 1)
    else:
        body = b'\x00' + packet
    if len(body) > MAX_FRAME:
        raise ValueError('frame exceeds size limit')
    return varint(len(body)) + body


def decode_frame(body, threshold):
    if not 0 < len(body) <= MAX_FRAME:
        raise ValueError('invalid frame size')
    if threshold is None:
        return body
    view = Cursor(body)
    expected = view.varint()
    compressed = view.rest()
    if expected == 0:
        if not compressed or len(compressed) >= threshold:
            raise ValueError('uncompressed packet above threshold')
        return compressed
    if not threshold <= expected <= MAX_FRAME:
        raise ValueError('invalid decompressed size')
    decoder = zlib.decompressobj()
    try:
        packet = decoder.decompress(compressed, expected + 1)
    except zlib.error as error:
        raise ValueError(f'invalid zlib frame: {error}') from error
    if (len(packet) != expected or not decoder.eof
            or decoder.unused_data or decoder.unconsumed_tail):
        raise ValueError('compression length mismatch')
    return packet


class Metrics:
    def __init__(self):
        self.wire_rx = self.wire_tx = 0
        self.payload_rx = self.payload_tx = 0
        self.received = Counter()
        self.sent = Counter()
        self.latencies = {}
        self.latency_counts = Counter()

    def sample(self, name, milliseconds):
        self.latency_counts[name] += 1
        values = self.latencies.setdefault(name, [])
        if len(values) < MAX_SAMPLES:
            values.append(round(milliseconds, 4))

    def report(self):
        return {
            'wire_bytes_received': self.wire_rx, 'wire_bytes_sent': self.wire_tx,
            'payload_bytes_received': self.payload_rx, 'payload_bytes_sent': self.payload_tx,
            'packets_received': dict(self.received), 'packets_sent': dict(self.sent),
            'latencies_ms': {name: latency_summary(values) for name, values in self.latencies.items()},
            'latency_observations': dict(self.latency_counts),
            'latency_sampling': f'first {MAX_SAMPLES} observations per metric; all packet and byte counters are exact',
        }


def latency_summary(values):
    ordered = sorted(values)
    if not ordered:
        return {'count': 0}
    return {'count': len(values), 'min': ordered[0], 'median': statistics.median(ordered),
            'p95': ordered[math.ceil(len(ordered) * .95) - 1],
            'p99': ordered[math.ceil(len(ordered) * .99) - 1], 'max': ordered[-1]}


async def read_frame(reader, threshold, metrics):
    async def exact(size):
        try:
            data = await reader.readexactly(size)
        except asyncio.IncompleteReadError as error:
            metrics.wire_rx += len(error.partial)
            raise
        metrics.wire_rx += len(data)
        return data
    size = 0
    for index in range(3):
        byte = (await exact(1))[0]
        size |= (byte & 127) << (index * 7)
        if not byte & 128:
            break
    else:
        raise ValueError('frame length exceeds three bytes')
    if not 0 < size <= MAX_FRAME:
        raise ValueError('invalid frame size')
    packet = decode_frame(await exact(size), threshold)
    metrics.payload_rx += len(packet)
    return packet


def palette_values(view, count, indirect_max):
    bits = view.take(1)[0]
    if bits == 0:
        value = view.varint()
        if value < 0:
            raise ValueError('negative palette value')
        return [value] * count
    if not 1 <= bits <= 31:
        raise ValueError('invalid palette bit width')
    palette = None
    if bits <= indirect_max:
        length = view.varint()
        if not 1 <= length <= (1 << bits):
            raise ValueError('invalid palette length')
        palette = [view.varint() for _ in range(length)]
        if min(palette) < 0:
            raise ValueError('negative palette value')
    per_word = 64 // bits
    result = []
    for _ in range((count + per_word - 1) // per_word):
        word = struct.unpack('>Q', view.take(8))[0]
        for _ in range(min(per_word, count - len(result))):
            value = word & ((1 << bits) - 1)
            word >>= bits
            if palette is not None:
                if value >= len(palette):
                    raise ValueError('palette index out of range')
                value = palette[value]
            result.append(value)
    return result


def chunk_columns(body, wanted):
    view = Cursor(body)
    cx, cz = struct.unpack('>ii', view.take(8))
    columns = {p: [] for p in wanted if (p[0] // 16, p[1] // 16) == (cx, cz)}
    if not columns:
        return columns
    heightmaps = view.varint()
    if not 0 <= heightmaps <= 16:
        raise ValueError('too many heightmaps')
    for _ in range(heightmaps):
        view.varint()
        words = view.varint()
        if not 0 <= words <= 1024:
            raise ValueError('heightmap too large')
        view.take(words * 8)
    size = view.varint()
    sections = Cursor(view.take(size))
    for _ in range(24):
        sections.take(4)
        blocks = palette_values(sections, 4096, 8)
        palette_values(sections, 64, 3)
        for (x, z), column in columns.items():
            column.extend(blocks[y * 256 + (z % 16) * 16 + x % 16] for y in range(16))
    if sections.rest():
        raise ValueError('unexpected chunk section data')
    return columns


def safe_floor(column):
    for index in range(len(column) - 3, -1, -1):
        if column[index] in SAFE_GROUND and column[index + 1:index + 4] == [AIR] * 3:
            return index - 64 + 1
    return None


def lane(index, spawn):
    x = math.floor(spawn[0]) - 14 + (index % 8) * 4
    z = math.floor(spawn[2]) - 14 + (index // 8) * 4
    return (x, z), (x + 2, z)


def spread_center(index):
    group = index // SPREAD_GROUP_SIZE
    return 8.5 + 64 * (group % 16), 64.0, 8.5 + 64 * (group // 16)


def spread_position(index, elapsed):
    x, y, z = spread_center(index)
    angle = math.tau * (index % SPREAD_GROUP_SIZE) / SPREAD_GROUP_SIZE
    radius = 2.5 * (1 - math.cos(math.tau * elapsed / 8))
    return x + radius * math.cos(angle), y, z + radius * math.sin(angle)


def required_cache(clients, view_distance=1):
    offsets = range(-view_distance, view_distance + 1)
    columns = set()
    for index in range(0, clients, SPREAD_GROUP_SIZE):
        x, _, z = spread_center(index)
        cx, cz = int(x) // 16, int(z) // 16
        columns.update((cx + dx, cz + dz) for dx in offsets for dz in offsets)
    return len(columns)


def cache_count(text):
    match = re.search(r'\boverworld cache (\d+) chunks\b', text)
    return int(match.group(1)) if match else None


def available_mib():
    if os.name == 'nt':
        import ctypes
        # MEMORYSTATUSEX starts with DWORD size, DWORD load, total and available physical bytes.
        status = ctypes.create_string_buffer(64)
        struct.pack_into('=I', status, 0, len(status))
        if not ctypes.windll.kernel32.GlobalMemoryStatusEx(status):
            raise ctypes.WinError()
        return struct.unpack_from('=Q', status, 16)[0] // (1024 * 1024)
    if sys.platform == 'linux':
        for line in Path('/proc/meminfo').read_text(encoding='ascii').splitlines():
            if line.startswith('MemAvailable:'):
                return int(line.split()[1]) // 1024
    if 'SC_AVPHYS_PAGES' in os.sysconf_names:
        return os.sysconf('SC_AVPHYS_PAGES') * os.sysconf('SC_PAGE_SIZE') // (1024 * 1024)
    raise OSError('cannot measure free physical memory for spread')


def text_component(body):
    view = Cursor(body)
    if view.take(1) != b'\x08':
        return f'[non-string NBT component: {body[:128].hex()}]'
    size = struct.unpack('>H', view.take(2))[0]
    raw = view.take(size).replace(b'\xc0\x80', b'\x00')
    return raw.decode('utf-8', errors='surrogatepass').encode('utf-16', errors='surrogatepass').decode('utf-16')


class Client:
    def __init__(self, args, index, shared):
        self.args, self.index, self.shared = args, index, shared
        self.name = f'ZLoad263_{index:02d}'
        self.metrics = Metrics()
        self.writer = self.reader = self.reader_task = None
        self.threshold = None
        self.phase = 'login'
        self.joined = False
        self.failure = self.disconnect = None
        self.socket_retries = 0
        self.closed = False
        self.closing = False
        self.close_error = None
        self.position = self.spawn = None
        self.anchor_column = self.target_column = None
        self.columns = {}
        self.loaded = set()
        self.batches = self.chunks = self.keepalives = self.moves = 0
        self.current_batch = None
        self.movement_started = None
        self.movement_seconds = 0
        self.logged_in = False
        self.pending_edit = None
        self.sequence = 0
        self.target = self.anchor = None
        self.target_state = None
        self.placed = False
        self.edit_results = Counter()
        self.edit_errors = []
        self.edit_skip = None
        self.pending_tps = None
        self.tps = []
        self.clock_first = self.clock_last = None
        self.clock_samples = 0
        self.clock_trace = []
        self.clock_regressed = False
        self.terrain_ready = False
        self.visible_mobs = {}
        self.mob_spawn_packets = self.mobs_at_start = 0
        self.unexpected_chunk_packets = 0
        self.measurement_rx = self.measurement_tx = 0
        self.max_excursion = 0.
        self.stop = asyncio.Event()
        self.send_lock = asyncio.Lock()

    def spread_ready(self):
        x, y, z = spread_center(self.index)
        if self.position != (x, y, z) or self.spawn != (x, y, z) or self.current_batch is not None:
            return False
        cx, cz = int(x) // 16, int(z) // 16
        radius = self.args.view_distance
        # A set of exactly the square's area with every coordinate in bounds
        # covers the complete view. No second 289-entry set per client needed.
        return (len(self.loaded) == (2 * radius + 1) ** 2
                and all(abs(x - cx) <= radius and abs(z - cz) <= radius for x, z in self.loaded))

    def observe_entity(self, body):
        view = Cursor(body)
        entity_id = view.varint()
        identity = view.take(16)
        kind = view.varint()
        if entity_id <= 0 or kind < 0:
            raise ValueError('invalid entity id or type')
        if kind not in MOB_TYPES:
            self.visible_mobs.pop(entity_id, None)
            return
        position = struct.unpack('>ddd', view.take(24))
        if not any(identity) or not all(map(math.isfinite, position)):
            raise ValueError('invalid mob identity or position')
        motion = view.take(1)[0]
        if motion:
            view.take(5)
            if motion & 4:
                view.varint()
        view.take(3)  # pitch, yaw and head rotation
        view.varint()
        if view.rest():
            raise ValueError('trailing mob spawn data')
        if len(self.visible_mobs) >= MAX_VISIBLE_MOBS and entity_id not in self.visible_mobs:
            raise ValueError('visible mob count exceeds server entity bound')
        self.visible_mobs[entity_id] = kind
        self.mob_spawn_packets += 1

    async def send(self, packet_id, body=b''):
        packet = varint(packet_id) + body
        wire = encode_frame(packet, self.threshold)
        async with self.send_lock:
            if self.closing:
                # The peer can still send a Keep Alive after our write_eof().
                # The receive loop treats this as local, intentional shutdown.
                raise ConnectionAbortedError('client write side is closed')
            self.writer.write(wire)
            self.metrics.wire_tx += len(wire)
            self.metrics.payload_tx += len(packet)
            self.metrics.sent[f'{self.phase}:{packet_id}'] += 1
            await asyncio.wait_for(self.writer.drain(), 3)

    async def read(self):
        packet = await read_frame(self.reader, self.threshold, self.metrics)
        return self.parse_packet(packet)

    def parse_packet(self, packet):
        view = Cursor(packet)
        packet_id = view.varint()
        if not 0 <= packet_id <= {'login': 5, 'configuration': 20, 'play': 143}[self.phase]:
            raise ValueError(f'invalid {self.phase} packet identifier {packet_id}')
        self.metrics.received[f'{self.phase}:{packet_id}'] += 1
        return packet_id, view.rest()

    async def open_connection(self):
        # A local Windows loopback client can exhaust socket buffers before
        # sending any data. Never reconnect an admitted or failed session.
        backoff = (.1, .3, 1.) if self.args.scenario == 'spread' else ()
        for delay in backoff:
            try:
                return await asyncio.open_connection(self.args.host, self.args.port)
            except OSError as error:
                if getattr(error, 'winerror', None) != 10055:
                    raise
                self.socket_retries += 1
                await asyncio.sleep(delay)
        return await asyncio.open_connection(self.args.host, self.args.port)

    async def join(self):
        try:
            # Scheduling a staggered start must not consume this client's I/O deadline.
            await asyncio.sleep(self.index * self.args.stagger_ms / 1000)
            async with asyncio.timeout(120 if self.args.scenario == 'spread' else 20):
                started = time.monotonic()
                self.reader, self.writer = await self.open_connection()
                await self.send(0, varint(PROTOCOL) + string('localhost') + struct.pack('>H', self.args.port) + b'\x02')
                await self.send(0, string(self.name) + bytes(16))
                while True:
                    kind, body = await self.read()
                    if kind == 3:
                        self.threshold = Cursor(body).varint()
                        if not 0 <= self.threshold <= MAX_FRAME:
                            raise ValueError('invalid compression threshold')
                    elif kind == 2:
                        break
                    elif kind == 0:
                        raise ValueError('login disconnect: ' + Cursor(body).string())
                    elif kind == 1:
                        raise ValueError('online-mode encryption requested; isolated offline test server required')
                    else:
                        raise ValueError(f'unexpected login packet {kind}')
                await self.send(3)
                self.phase = 'configuration'
                while True:
                    kind, body = await self.read()
                    if kind == 1:
                        channel = Cursor(body).string()
                        if channel == 'horizon:mod_list':
                            if self.args.profile == 'horizon':
                                await self.send(2, string(channel) + b'\x00')
                            else:
                                await self.send(2, string('minecraft:brand') + string('vanilla'))
                    elif kind == 15:
                        await self.send(7, body)
                    elif kind == 3:
                        await self.send(3)
                        break
                    elif kind == 2:
                        raise ValueError('configuration disconnect: ' + text_component(body))
                    elif kind == 4:
                        await self.send(4, body)
                self.phase = 'play'
                while not (self.logged_in and self.position and self.batches
                           and (self.args.scenario != 'spread' or self.spread_ready())):
                    await self.handle_play(*await self.read())
                await self.send(44)
                self.joined = True
                self.terrain_ready = self.args.scenario == 'spread'
                self.metrics.sample('join', (time.monotonic() - started) * 1000)
                self.reader_task = asyncio.create_task(self.receive())
                if self.args.scenario not in ('idle', 'crowd', 'spread'):
                    self.prepare_lane()
        except (OSError, ValueError, asyncio.TimeoutError, asyncio.IncompleteReadError) as error:
            self.failure = f'{type(error).__name__}: {error}'
            self.stop.set()
            await self.close()

    def prepare_lane(self):
        anchor = self.columns.get(self.anchor_column)
        target = self.columns.get(self.target_column)
        if not anchor or not target:
            self.edit_skip = 'assigned lane was not delivered in the initial chunks'
            return
        ground = safe_floor(anchor)
        if ground is None or safe_floor(target) != ground:
            self.edit_skip = 'lane lacks a matching flat supported surface with three air blocks'
            return
        if abs(ground - self.spawn[1]) > 2:
            self.edit_skip = 'lane surface is too far from spawn height'
            return
        self.anchor = (self.anchor_column[0] + .5, float(ground), self.anchor_column[1] + .5)
        self.target = (self.target_column[0], ground, self.target_column[1])
        self.target_state = AIR

    def observe_game_clock(self, body):
        started = self.shared.get('started')
        if started is None or self.closing:
            return
        elapsed = time.monotonic() - started
        if not 0 <= elapsed < self.args.duration:
            return
        # World age is independent of the daylight cycle. Only the leading
        # signed long is needed, regardless of optional clock data after it.
        tick = struct.unpack('>q', Cursor(body).take(8))[0]
        if self.clock_last is not None and tick < self.clock_last[1]:
            self.clock_regressed = True
        self.clock_last = elapsed, tick
        # Retain the leader's world clock packets for time-series plots.
        # These are observed times, independent of the rolling /tps window.
        if len(self.clock_trace) < MAX_SAMPLES:
            self.clock_trace.append(self.clock_last)
        if self.clock_first is None:
            self.clock_first = self.clock_last
        self.clock_samples += 1

    def game_clock_report(self):
        if self.clock_samples < 2 or self.clock_regressed:
            return None
        first_time, first_tick = self.clock_first
        last_time, last_tick = self.clock_last
        seconds = last_time - first_time
        if seconds <= 0:
            return None
        ticks = last_tick - first_tick
        return {'samples': self.clock_samples,
                'first_elapsed_seconds': first_time, 'last_elapsed_seconds': last_time,
                'first_game_tick': first_tick, 'last_game_tick': last_tick,
                'tick_delta': ticks, 'elapsed_seconds': seconds, 'tps': ticks / seconds}

    async def handle_play(self, kind, body):
        if self.args.scenario == 'spread' and self.shared.get('started') and kind in (11, 12, 38, 46):
            self.unexpected_chunk_packets += 1
            raise ValueError(f'unexpected terrain packet {kind} during spread movement')
        if kind == 32:
            self.disconnect = text_component(body)
            raise ValueError('server disconnect: ' + self.disconnect)
        if kind == 50:
            self.logged_in = True
        elif kind == 1 and self.args.require_mobs:
            self.observe_entity(body)
        elif kind == 78 and self.args.require_mobs:
            view = Cursor(body)
            count = view.varint()
            if not 0 <= count <= 65536:
                raise ValueError('invalid entity removal count')
            for _ in range(count):
                self.visible_mobs.pop(view.varint(), None)
            if view.rest():
                raise ValueError('trailing entity removal data')
        elif kind == 73:
            view = Cursor(body)
            teleport = view.varint()
            xyz = struct.unpack('>ddd', view.take(24))
            view.take(24)
            rotation = view.take(8)
            if view.take(4) != bytes(4) or view.rest():
                raise ValueError('relative teleport flags are unsupported by this workload')
            if not all(math.isfinite(value) for value in xyz):
                raise ValueError('invalid teleport position')
            if self.args.scenario == 'spread' and (self.spawn is not None or xyz != spread_center(self.index)):
                raise ValueError(f'unexpected spread teleport {xyz}, expected initial {spread_center(self.index)}')
            self.position = xyz
            if self.spawn is None:
                self.spawn = xyz
                if self.args.scenario not in ('idle', 'crowd', 'spread'):
                    self.anchor_column, self.target_column = lane(self.index, xyz)
            await self.send(0, varint(teleport) + struct.pack('>ddd', *xyz) + rotation)
        elif kind == 45:
            if len(body) != 8:
                raise ValueError('invalid keepalive length')
            started = time.monotonic()
            await self.send(28, body)
            self.keepalives += 1
            self.metrics.sample('keepalive_client_turnaround', (time.monotonic() - started) * 1000)
        elif kind == 46:
            if self.current_batch is None:
                raise ValueError('chunk received outside a batch')
            self.current_batch += 1
            self.chunks += 1
            chunk = struct.unpack('>ii', Cursor(body).take(8))
            if self.args.scenario == 'spread':
                x, _, z = spread_center(self.index)
                if max(abs(chunk[0] - int(x) // 16), abs(chunk[1] - int(z) // 16)) > self.args.view_distance:
                    raise ValueError(f'chunk {chunk} outside configured spread view')
            if len(self.loaded) >= 4096 and chunk not in self.loaded:
                raise ValueError('delivered chunk count exceeds client bound')
            self.loaded.add(chunk)
            if self.anchor_column:
                self.columns.update(chunk_columns(body, [self.anchor_column, self.target_column]))
        elif kind == 38:
            z, x = struct.unpack('>ii', Cursor(body).take(8))
            self.loaded.discard((x, z))
        elif kind == 12:
            if self.current_batch is not None or body:
                raise ValueError('invalid chunk batch start')
            self.current_batch = 0
        elif kind == 11:
            view = Cursor(body)
            count = view.varint()
            if count != self.current_batch or view.rest() or (self.batches == 0 and count <= 0):
                raise ValueError('chunk batch count does not match received chunks')
            self.current_batch = None
            self.batches += 1
            await self.send(11, struct.pack('>f', 8.0))
        elif kind == 8:
            view = Cursor(body)
            position = unpack_position(view.take(8))
            state = view.varint()
            if position == self.target:
                self.target_state = state
            if self.pending_edit and position == self.pending_edit['position']:
                self.pending_edit['seen'] = state == self.pending_edit['expected']
        elif kind == 4:
            sequence = Cursor(body).varint()
            pending = self.pending_edit
            if pending and sequence == pending['sequence'] and not pending['future'].done():
                self.edit_results['acknowledged'] += 1
                latency = (time.monotonic() - pending['sent']) * 1000
                self.metrics.sample('block_ack_round_trip', latency)
                pending['future'].set_result({'ok': pending['seen'] and pending['rejection'] is None,
                                              'reason': pending['rejection'] or 'expected block update absent before acknowledgement'})
        elif kind == 115 and self.args.scenario == 'spread' and self.index == self.shared.get('clock_index', 0):
            self.observe_game_clock(body)
        elif kind == 124:
            text = text_component(body)
            if self.pending_edit and text.startswith('Block interaction rejected:'):
                self.pending_edit['rejection'] = text
            if self.pending_tps is not None and 'TPS' in text:
                elapsed = (time.monotonic() - self.pending_tps) * 1000
                self.metrics.sample('tps_command_round_trip', elapsed)
                self.tps.append({'elapsed_seconds': round(time.monotonic() - self.shared.get('started', time.monotonic()), 3),
                                 'text': text, 'round_trip_ms': round(elapsed, 3)})
                self.pending_tps = None
        elif kind == 71:
            view = Cursor(body)
            flags = view.take(1)[0]
            count = view.varint()
            if flags & 1:
                if flags != 0x9d or not 1 <= count <= 65536:
                    raise ValueError('unexpected player info add header')
                for _ in range(count):
                    view.take(16)
                    if view.string(16) not in self.shared['names']:
                        self.shared['foreign_player'] = True
                    properties = view.varint()
                    if not 0 <= properties <= 1024:
                        raise ValueError('invalid player property count')
                    for _ in range(properties):
                        view.string()
                        view.string()
                        if view.take(1)[0]:
                            view.string()
                    view.varint()  # game mode
                    view.take(1)   # listed
                    view.varint()  # latency
                    view.take(1)   # hat
                if view.rest():
                    raise ValueError('trailing player info add data')

    async def receive_crowd(self):
        # A dense movement tick may carry thousands of tiny frames. Read one
        # bounded batch at a time and retain only an unfinished frame across reads.
        data = bytearray()
        count_only = {kind: f'play:{kind}' for kind in (35, 54, 55, 57, 85, 101, 104)}
        while chunk := await self.reader.read(65536):
            self.metrics.wire_rx += len(chunk)
            data.extend(chunk)
            start = 0
            while start < len(data):
                size = data[start]
                body = start + 1
                if size >= 128:
                    if body >= len(data):
                        break
                    size = (size & 127) | (data[body] << 7)
                    body += 1
                    if size >= 16384:
                        if body >= len(data):
                            break
                        size = (size & 16383) | (data[body] << 14)
                        body += 1
                if not 0 < size <= MAX_FRAME:
                    raise ValueError('invalid frame size')
                end = body + size
                if end > len(data):
                    break
                # Count ordinary position, head, metadata and equipment frames
                # in place. Only latency-only TAB messages can skip parsing.
                # Keep the full profile and foreign-player checks on ADD.
                label = None
                if self.threshold is not None and 1 < size <= self.threshold and data[body] == 0:
                    kind = data[body+1]
                    label = count_only.get(kind)
                    if (kind == 71 and size >= 21 and data[body+2] == 0x10
                            and 1 <= data[body+3] <= 11
                            and 17 * data[body+3] <= size - 4 <= 21 * data[body+3]):
                        label = 'play:71'
                if label is not None:
                    self.metrics.payload_rx += size - 1
                    self.metrics.received[label] += 1
                else:
                    packet = decode_frame(bytes(data[body:end]), self.threshold)
                    self.metrics.payload_rx += len(packet)
                    await self.handle_play(*self.parse_packet(packet))
                start = end
            del data[:start]
            await asyncio.sleep(0)
        raise asyncio.IncompleteReadError(bytes(data), len(data) + 1)

    async def receive(self):
        try:
            if self.args.scenario in ('crowd', 'spread'):
                await self.receive_crowd()
                return
            while True:
                await self.handle_play(*await self.read())
        except asyncio.CancelledError:
            raise
        except (OSError, ValueError, asyncio.IncompleteReadError) as error:
            if not self.closing:
                self.disconnect = self.disconnect or f'{type(error).__name__}: {error}'
            self.stop.set()

    async def move(self, position):
        if (math.floor(position[0]) // 16, math.floor(position[2]) // 16) not in self.loaded:
            raise ValueError('movement destination was not delivered')
        await self.send(31, struct.pack('>dddffB', *position, 0.0, 0.0, 1))
        self.position = position
        self.moves += 1

    def body_at_target(self):
        x, y, z = self.target
        for client in self.shared['clients']:
            if client.position and not client.closed:
                px, py, pz = client.position
                if px + .31 > x and px - .31 < x + 1 and pz + .31 > z and pz - .31 < z + 1 and py + 1.8 > y and py < y + 1:
                    return True
        return False

    async def edit(self, place):
        operation = 'place' if place else 'break'
        if self.shared.get('foreign_player'):
            self.edit_skip = 'a player outside this test was observed; edits stopped'
            return
        if self.body_at_target():
            self.edit_results['body_avoided'] += 1
            return
        if (self.target[0] // 16, self.target[2] // 16) not in self.loaded:
            raise ValueError('edit target was not delivered')
        required = AIR if place else STONE
        if self.target_state != required:
            self.edit_skip = 'target changed outside this client; edits stopped'
            return
        self.sequence += 1
        future = asyncio.get_running_loop().create_future()
        self.pending_edit = {'sequence': self.sequence, 'position': self.target, 'expected': STONE if place else AIR,
                             'seen': False, 'rejection': None, 'sent': time.monotonic(), 'future': future}
        if place:
            x, y, z = self.target
            body = b'\x00' + pack_position((x, y - 1, z)) + b'\x01' + struct.pack('>fff', .5, 1.0, .5) + b'\x00\x00' + varint(self.sequence)
            await self.send(66, body)
        else:
            await self.send(41, b'\x00' + pack_position(self.target) + b'\x01' + varint(self.sequence))
        self.edit_results[f'{operation}_sent'] += 1
        try:
            result = await asyncio.wait_for(future, 3)
            if result['ok']:
                self.edit_results[f'{operation}_confirmed'] += 1
                self.placed = place
            else:
                self.edit_results[f'{operation}_rejected'] += 1
                if len(self.edit_errors) < 16:
                    self.edit_errors.append(result['reason'])
        except asyncio.TimeoutError:
            self.edit_results[f'{operation}_timeout'] += 1
            self.edit_skip = 'edit acknowledgement timed out; outcome unknown'
        finally:
            self.pending_edit = None

    async def workload(self, started):
        if not self.joined:
            return
        duration = self.args.duration
        initial_wire = self.metrics.wire_rx, self.metrics.wire_tx
        next_move = next_edit = next_tps = started
        lane_ready = False
        try:
            while not self.stop.is_set():
                now = time.monotonic()
                elapsed = now - started
                if elapsed >= duration:
                    # The first client to reach the common deadline marks the
                    # end of this worker's CPU window before connection cleanup.
                    if self.args.scenario == 'spread' and 'worker_end' not in self.shared:
                        self.shared['worker_end'] = now, time.process_time()
                    break
                mode = self.args.scenario
                phase = ('idle' if elapsed < duration / 3 else 'move' if elapsed < 2 * duration / 3 else 'edit') if mode == 'mixed' else mode
                if self.index == 0 and now >= next_tps:
                    if self.pending_tps is not None:
                        self.edit_results['tps_timeouts'] += 1
                    self.pending_tps = time.monotonic()
                    await self.send(7, string('tps'))
                    next_tps = now + 5
                if phase in ('crowd', 'spread') and not lane_ready:
                    self.anchor = self.spawn
                    lane_ready = True
                    self.movement_started = now
                    # Distribute moves throughout the period to avoid one large
                    # artificial burst whenever all clients wake at once.
                    next_move = now + self.index / (self.args.clients * self.args.move_hz)
                elif phase in ('move', 'edit') and self.anchor and not lane_ready:
                    await self.move(self.anchor)
                    await self.send(54, struct.pack('>h', 0))
                    await self.send(57, struct.pack('>h', 36) + b'\x40\x01\x00\x00')
                    lane_ready = True
                    self.movement_started = time.monotonic()
                    next_move = now
                if phase in ('move', 'edit', 'crowd', 'spread') and lane_ready and now >= next_move:
                    self.metrics.sample('movement_scheduler_lateness', (now - next_move) * 1000)
                    x, y, z = self.anchor
                    if phase == 'spread':
                        target = spread_position(self.index, elapsed)
                        await self.move(target)
                        self.max_excursion = max(self.max_excursion, math.hypot(target[0] - x, target[2] - z))
                        interval = 1 / self.args.move_hz
                        next_move += interval
                        if next_move <= now:
                            next_move = now + interval
                    else:
                        angle = elapsed * .8 + self.index
                        await self.move((x + .2 * math.sin(angle), y, z + .2 * math.cos(angle)))
                        next_move = now + 1 / self.args.move_hz
                if phase == 'edit' and lane_ready and not self.edit_skip and now >= next_edit:
                    await self.edit(not self.placed)
                    next_edit = time.monotonic() + 1
                if phase == 'spread':
                    # The reader is independent. Wake the sender for its next
                    # assigned slot instead of polling 5000 timers at 50 Hz.
                    deadline = min(started + duration, next_move)
                    if self.index == 0:
                        deadline = min(deadline, next_tps)
                    await asyncio.sleep(max(0., deadline - time.monotonic()))
                else:
                    await asyncio.sleep(.02)
            if self.placed and not self.stop.is_set() and not self.edit_skip:
                await self.edit(False)
        except (OSError, ValueError, asyncio.TimeoutError) as error:
            self.failure = f'workload {type(error).__name__}: {error}'
        finally:
            self.measurement_rx = self.metrics.wire_rx - initial_wire[0]
            self.measurement_tx = self.metrics.wire_tx - initial_wire[1]
            if self.movement_started is not None:
                self.movement_seconds = time.monotonic() - self.movement_started
            await self.close()

    async def close(self):
        if self.closed or self.close_error:
            return
        self.closing = True
        if self.reader_task and not self.reader_task.done() and self.writer.can_write_eof():
            try:
                self.writer.write_eof()
                await asyncio.wait_for(asyncio.shield(self.reader_task), 2)
            except (OSError, asyncio.TimeoutError) as error:
                self.close_error = f'graceful shutdown: {error or type(error).__name__}'
        if self.reader_task:
            self.reader_task.cancel()
            await asyncio.gather(self.reader_task, return_exceptions=True)
            self.reader_task = None
        if self.writer:
            self.writer.close()
            try:
                await asyncio.wait_for(self.writer.wait_closed(), 3)
            except (OSError, asyncio.TimeoutError) as error:
                self.close_error = str(error) or type(error).__name__
                self.writer.transport.abort()
                return
        self.closed = True

    def report(self):
        return {'name': self.name, 'joined': self.joined, 'join_or_workload_failure': self.failure,
                'socket_retries': self.socket_retries,
                'disconnect': self.disconnect, 'connection_closed': self.closed, 'close_error': self.close_error,
                'compression_threshold': self.threshold, 'chunks': self.chunks, 'chunk_batches': self.batches,
                'planned_connect_stagger_seconds': self.index * self.args.stagger_ms / 1000,
                'terrain_ready': self.terrain_ready, 'unexpected_chunk_packets': self.unexpected_chunk_packets,
                'mob_spawn_packets': self.mob_spawn_packets, 'visible_mobs_at_start': self.mobs_at_start,
                'measurement_wire_bytes_received': self.measurement_rx,
                'measurement_wire_bytes_sent': self.measurement_tx,
                'max_excursion_blocks': round(self.max_excursion, 4),
                'spawn': self.spawn,
                'keepalives_answered': self.keepalives, 'movement_packets': self.moves,
                'movement_active_seconds': round(self.movement_seconds, 3),
                'actual_movement_packets_per_second': round(self.moves / self.movement_seconds, 3) if self.movement_seconds else 0,
                'edit_counts': dict(self.edit_results), 'edit_errors': self.edit_errors, 'edit_skip': self.edit_skip,
                'test_block_left': self.placed or self.target_state == STONE,
                'target': self.target, 'tps_replies': self.tps, **self.metrics.report()}


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--host', default='127.0.0.1', help='literal loopback address only; no DNS')
    parser.add_argument('--port', type=int, default=25565)
    parser.add_argument('--clients', type=int, default=16, help='1..64, 1..1000 for idle/crowd, 1..5000 for spread')
    parser.add_argument('--duration', type=float, default=60, help='workload seconds after joins, 1..600')
    parser.add_argument('--move-hz', type=int, default=10, help='movement packets/client/second, 1..20')
    parser.add_argument('--scenario', choices=['idle', 'move', 'edit', 'mixed', 'crowd', 'spread'], default='mixed')
    parser.add_argument('--stagger-ms', type=int, default=50, help='spread login interval, 10..100 ms')
    parser.add_argument('--warmup-seconds', type=float, default=5, help='spread warmup after terrain validation, 0..120')
    parser.add_argument('--ready-file', type=Path, help='new JSON marker when spread terrain is ready')
    parser.add_argument('--view-distance', type=int, default=1, help='expected spread chunk radius, 1..8')
    parser.add_argument('--require-mobs', action='store_true', help='require at least one spread mob observer')
    parser.add_argument('--profile', choices=['java', 'horizon'], default='java')
    parser.add_argument('--output', type=Path, default=Path('.local/load-test.json'))
    args = parser.parse_args(argv)
    try:
        host = ipaddress.ip_address(args.host)
        if not host.is_loopback:
            raise ValueError('not loopback')
    except ValueError:
        parser.error('--host must be a literal loopback address')
    limit = MAX_SHARED_CLIENTS if args.scenario in ('idle', 'crowd') else MAX_CLIENTS
    if args.scenario == 'spread':
        limit = MAX_SPREAD_CLIENTS
        if not 1 <= args.view_distance <= 8:
            parser.error('spread requires --view-distance 1..8')
        if not 10 <= args.stagger_ms <= 100 or not 0 <= args.warmup_seconds <= 120:
            parser.error('spread requires --stagger-ms 10..100 and --warmup-seconds 0..120')
        if args.ready_file and (args.ready_file.exists() or args.ready_file.resolve() == args.output.resolve()):
            parser.error('--ready-file must be a new file distinct from --output')
    elif (args.stagger_ms != 50 or args.warmup_seconds != 5 or args.ready_file
          or args.view_distance != 1 or args.require_mobs):
        parser.error('stagger, warmup, ready-file, view-distance and require-mobs options require spread')
    if (not 1 <= args.port <= 65535 or not 1 <= args.clients <= limit
            or not math.isfinite(args.duration) or not 1 <= args.duration <= MAX_SECONDS
            or not 1 <= args.move_hz <= 20):
        parser.error(f'port 1..65535, clients 1..{limit}, duration 1..600, move-hz 1..20 required')
    return args


async def probe_cache(client):
    required = required_cache(client.args.clients, client.args.view_distance)
    last = 'no /tps reply'
    try:
        async with asyncio.timeout(60):
            while True:
                replies = len(client.tps)
                client.pending_tps = time.monotonic()
                await client.send(7, string('tps'))
                while len(client.tps) == replies:
                    await asyncio.sleep(.05)
                last = client.tps[-1]['text']
                count = cache_count(last)
                if count is not None and count >= required:
                    client.tps.clear()
                    return count, last
                await asyncio.sleep(.5)
    except TimeoutError as error:
        raise ValueError(f'expected at least {required} cached overworld chunks, received {last}') from error


async def spread_gate(args, clients, barrier, status, mob_counts=None):
    chunks_per_client = (2 * args.view_distance + 1) ** 2

    async def rendezvous():
        if not all(c.joined and c.spread_ready() and not c.stop.is_set() for c in clients):
            raise ValueError(f'spread group did not retain {chunks_per_client} chunks per player at their expected positions')
        if barrier is not None:
            await asyncio.to_thread(barrier.wait)

    async def visible_observers():
        if not args.require_mobs:
            return 0
        # All workers snapshot their own visible entities. Read everyone's
        # counts before any worker can publish the next sample.
        for attempt in range(31):
            if attempt:
                await asyncio.sleep(.5)
            ids = set()
            local = 0
            for client in clients:
                client.mobs_at_start = len(client.visible_mobs)
                if client.mobs_at_start:
                    ids.update(client.visible_mobs)
                    local += 1
            if mob_counts is not None:
                mob_counts[clients[0].index] = local
                await rendezvous()
                observers = sum(mob_counts)
                await rendezvous()
            else:
                observers = local
            if observers:
                status['visible_mob_ids'] = ids
                return observers
        raise ValueError('no client currently sees a supported mob after loading terrain')

    await rendezvous()
    if clients[0].index == 0:
        count, _ = await probe_cache(clients[0])
    if args.require_mobs:
        await rendezvous()
    observers = await visible_observers()
    if clients[0].index == 0 and args.ready_file:
        args.ready_file.parent.mkdir(parents=True, exist_ok=True)
        info = {'event': 'terrain_ready', 'clients': args.clients, 'chunks_per_client': chunks_per_client,
                'view_distance': args.view_distance, 'mob_observers': observers,
                'cached_chunks': count, 'warmup_seconds': args.warmup_seconds,
                'created_utc': datetime.now(timezone.utc).isoformat()}
        with args.ready_file.open('x', encoding='utf-8') as marker:
            json.dump(info, marker)
    await rendezvous()
    await asyncio.sleep(args.warmup_seconds)
    if clients[0].index == 0:
        count, text = await probe_cache(clients[0])
        status.update(cache_before_movement=count, cache_probe_text=text)
    await rendezvous()
    await visible_observers()
    status['movement_start_utc'] = datetime.now(timezone.utc).isoformat()


async def watch_spread(owner, clients, shared, cancel, status):
    while True:
        try:
            if cancel is not None and cancel.is_set():
                reason = 'another spread worker aborted'
            elif any(c.failure or c.disconnect or (c.stop.is_set() and not c.closing) for c in clients):
                reason = 'client failed or disconnected before completion'
            elif shared['foreign_player']:
                reason = 'unexpected player outside the isolated spread workload'
            elif clients[0].index == 0 and available_mib() < MIN_FREE_MIB:
                reason = f'less than {MIN_FREE_MIB} MiB available during spread'
            else:
                await asyncio.sleep(.25)
                continue
        except OSError as error:
            reason = f'free memory check failed: {error}'
        status['error'] = reason
        owner.cancel()
        return


async def run_group(args, indices, barrier=None, cancel=None, mob_counts=None):
    shared = {'clients': [], 'foreign_player': False}
    clients = [Client(args, index, shared) for index in indices]
    shared['clients'] = clients
    shared['names'] = frozenset(f'ZLoad263_{index:02d}' for index in range(args.clients))
    interrupted = False
    status = {}
    watcher = None
    if args.scenario == 'spread':
        # run_crowd assigns worker i every Nth client, starting with i.
        worker = clients[0].index
        shared['clock_index'] = worker if worker < 3 else None
        watcher = asyncio.create_task(watch_spread(asyncio.current_task(), clients, shared, cancel, status))
    try:
        await asyncio.gather(*(client.join() for client in clients))
        if args.scenario == 'spread':
            await spread_gate(args, clients, barrier, status, mob_counts)
        elif barrier is not None:
            await asyncio.to_thread(barrier.wait)
        shared['started'] = time.monotonic()
        if args.scenario == 'spread':
            cpu_start = time.process_time()
        await asyncio.gather(*(client.workload(shared['started']) for client in clients))
    except (asyncio.CancelledError, threading.BrokenBarrierError, ValueError, OSError) as error:
        if args.scenario != 'spread' and not isinstance(error, asyncio.CancelledError):
            raise
        interrupted = True
        status.setdefault('error', str(error) or type(error).__name__)
        if cancel is not None:
            cancel.set()
        if barrier is not None:
            barrier.abort()
    finally:
        if watcher is not None:
            watcher.cancel()
            await asyncio.gather(watcher, return_exceptions=True)
        await asyncio.gather(*(client.close() for client in clients))
        if args.scenario == 'spread':
            if 'worker_end' in shared:
                end, cpu_end = shared['worker_end']
                seconds = end - shared['started']
                cpu = cpu_end - cpu_start
                status['worker_cpu'] = {
                    'worker': worker, 'clients': len(clients),
                    'cpu_seconds': round(cpu, 6), 'wall_seconds': round(seconds, 6),
                    'cpu_pct_one_core': round(100 * cpu / seconds, 3),
                }
            if shared['clock_index'] is not None:
                status['game_clock'] = clients[0].game_clock_report()
                status['clock_trace'] = clients[0].clock_trace
        results = [client.report() for client in clients]
        incomplete = [c.name for c in clients if c.joined and (
            (c.index == 0 and not c.tps)
            or
            (args.scenario in ('move', 'mixed', 'edit', 'crowd', 'spread') and c.moves == 0)
            or (args.scenario == 'spread' and (not c.terrain_ready or c.unexpected_chunk_packets))
            or (args.scenario in ('edit', 'mixed') and (
                not c.edit_results['place_confirmed'] or not c.edit_results['break_confirmed']
                or c.edit_skip or c.edit_errors or c.placed or c.target_state == STONE)))]
    return results, incomplete, interrupted, shared['foreign_player'], status


def save_report(args, groups, started):
    results = sorted((c for group in groups for c in group[0]), key=lambda c: c['name'])
    incomplete = [name for group in groups for name in group[1]]
    interrupted = any(group[2] for group in groups)
    if len(results) != args.clients or len({c['name'] for c in results}) != args.clients:
        raise ValueError('incomplete or duplicate load worker results')
    report = {
        'schema': 1, 'minecraft': '26.3', 'protocol': PROTOCOL,
        'created_utc': datetime.now(timezone.utc).isoformat(), 'python': platform.python_version(),
        'endpoint': f'{args.host}:{args.port}', 'scenario': args.scenario, 'profile': args.profile,
        'requested_clients': args.clients, 'requested_workload_seconds': args.duration,
        'elapsed_seconds_including_join_and_close': round(time.monotonic() - started, 3),
        'movement_hz': args.move_hz, 'edit_interval_seconds': 1, 'interrupted': interrupted,
        'client_processes': len(groups),
        'joined': sum(c['joined'] for c in results),
        'failed_clients': sum(bool(c['join_or_workload_failure']) for c in results),
        'unexpected_disconnects': sum(bool(c['disconnect']) for c in results),
        'all_connections_closed': all(c['connection_closed'] for c in results),
        'connection_close_errors': sum(bool(c['close_error']) for c in results),
        'foreign_player_observed': any(group[3] for group in groups),
        'workload_incomplete_clients': incomplete,
        'wire_bytes_received': sum(c['wire_bytes_received'] for c in results),
        'wire_bytes_sent': sum(c['wire_bytes_sent'] for c in results),
        'clients': results,
        'measurement_scope': 'Synthetic loopback workload; not a player-capacity claim. Keepalive latency is client turnaround, not network RTT. Block success requires a matching update before its ACK.',
    }
    if args.scenario == 'spread':
        status = groups[0][4]
        visible_ids = set().union(*(group[4].get('visible_mob_ids', ()) for group in groups))
        report['spread'] = {
            'view_distance': args.view_distance,
            'socket_retries': sum(c['socket_retries'] for c in results),
            'chunks_per_client': (2 * args.view_distance + 1) ** 2,
            'loaded_clients': sum(c['terrain_ready'] for c in results),
            'required_cached_chunks': required_cache(args.clients, args.view_distance),
            'require_mobs': args.require_mobs,
            'mob_observers_at_start': sum(c['visible_mobs_at_start'] > 0 for c in results),
            'visible_mobs_at_start': len(visible_ids),
            'mob_spawn_packets': sum(c['mob_spawn_packets'] for c in results),
            'cache_before_movement': status.get('cache_before_movement'),
            'cache_probe_text': status.get('cache_probe_text'),
            'movement_start_utc': status.get('movement_start_utc'),
            'game_clock': status.get('game_clock'),
            'clock_trace': status.get('clock_trace', []),
            'worker_clocks': [
                {'worker': i, 'movement_start_utc': group[4].get('movement_start_utc'),
                 'game_clock': group[4].get('game_clock'), 'clock_trace': group[4].get('clock_trace', [])}
                for i, group in enumerate(groups[1:3], 1)
            ],
            'worker_cpu': [group[4]['worker_cpu'] for group in groups if 'worker_cpu' in group[4]],
            'warmup_seconds': args.warmup_seconds,
            'unexpected_chunk_packets': sum(c['unexpected_chunk_packets'] for c in results),
            'movement_packets': sum(c['movement_packets'] for c in results),
            'measurement_wire_bytes_received': sum(c['measurement_wire_bytes_received'] for c in results),
            'measurement_wire_bytes_sent': sum(c['measurement_wire_bytes_sent'] for c in results),
            'aborted': interrupted,
            'errors': sorted({group[4]['error'] for group in groups if 'error' in group[4]}),
        }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open('w', encoding='utf-8') as output:
        json.dump(report, output, ensure_ascii=False, indent=2)
        output.write('\n')
    return report


async def run(args):
    started = time.monotonic()
    return save_report(args, [await run_group(args, range(args.clients))], started)


def init_worker(barrier, cancel, counts):
    global join_barrier, group_cancel, mob_counts
    join_barrier = barrier
    group_cancel = cancel
    mob_counts = counts


def run_worker(args, indices):
    return asyncio.run(run_group(args, indices, join_barrier, group_cancel, mob_counts))


def run_crowd(args):
    import multiprocessing
    from concurrent.futures import ProcessPoolExecutor
    started = time.monotonic()
    workers = min(12, max(1, (os.cpu_count() or 1) // 2), math.ceil(args.clients / 80))
    context = multiprocessing.get_context('spawn')
    cancel = None
    if args.scenario == 'spread':
        if available_mib() < MIN_FREE_MIB + 1024:
            raise SystemExit('spread requires at least 3 GiB free before starting')
        workers = min(16, max(1, os.cpu_count() or 1), math.ceil(args.clients / 32))
        cancel = context.Event()
    counts = context.Array('i', workers, lock=False) if args.require_mobs else None
    barrier = context.Barrier(workers, timeout=180 + args.clients * args.stagger_ms / 1000)
    with ProcessPoolExecutor(workers, mp_context=context, initializer=init_worker,
                             initargs=(barrier, cancel, counts)) as pool:
        tasks = [pool.submit(run_worker, args, range(i, args.clients, workers))
                 for i in range(workers)]
        try:
            return save_report(args, [task.result() for task in tasks], started)
        finally:
            if cancel is not None:
                cancel.set()
                barrier.abort()


def main():
    args = parse_args()
    report = run_crowd(args) if args.scenario in ('crowd', 'spread') else asyncio.run(run(args))
    print(f"Joined {report['joined']}/{args.clients}; failures {report['failed_clients']}; disconnects {report['unexpected_disconnects']}; report {args.output}")
    return 1 if report['failed_clients'] or report['unexpected_disconnects'] or report['interrupted'] or report['workload_incomplete_clients'] or report['connection_close_errors'] or not report['all_connections_closed'] else 0


if __name__ == '__main__':
    sys.exit(main())
