import asyncio
import contextlib
import importlib.util
import io
import json
import math
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch
import zlib

spec = importlib.util.spec_from_file_location('load_test', Path(__file__).with_name('load-test.py'))
load = importlib.util.module_from_spec(spec)
spec.loader.exec_module(load)


def spawn_packet(entity, kind, x=8.5):
    return (load.varint(entity) + bytes(range(16)) + load.varint(kind)
            + struct.pack('>ddd', x, 64., 8.5) + bytes(5))


def flat_chunk(x=0, z=0):
    sections = bytearray()
    for section in range(24):
        state = 1 if section < 8 else 0
        sections += struct.pack('>HH', 4096 if state else 0, 0)
        sections += b'\x00' + load.varint(state) + b'\x00\x01'
    return struct.pack('>ii', x, z) + b'\x00' + load.varint(len(sections)) + sections


class CodecTests(unittest.TestCase):
    def test_spread_uses_union_of_overlapping_17_by_17_views(self):
        args = load.parse_args(['--scenario', 'spread', '--clients', '5000',
                                '--view-distance', '8', '--require-mobs'])
        self.assertTrue(args.require_mobs)
        self.assertEqual(load.required_cache(20, 8), 17 * 17)
        self.assertEqual(load.required_cache(40, 8), 21 * 17)
        # 16 columns of groups, 15 complete rows and 10 groups in the last row.
        self.assertEqual(load.required_cache(5000, 8), 77 * 73 + 53 * 4)
        client = load.Client(args, 4999, {'clients': []})
        client.position = client.spawn = load.spread_center(4999)
        client.loaded = {(36 + dx, 60 + dz) for dx in range(-8, 9) for dz in range(-8, 9)}
        self.assertTrue(client.spread_ready())
        client.loaded.remove((44, 68))
        client.loaded.add((45, 68))
        self.assertFalse(client.spread_ready())
        for options in [['--scenario', 'idle', '--require-mobs'],
                        ['--scenario', 'spread', '--view-distance', '0'],
                        ['--scenario', 'spread', '--view-distance', '33']]:
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                load.parse_args(options)

    def test_spread_checks_aggregate_overworld_cache_only(self):
        self.assertEqual(load.required_cache(40), 18)
        self.assertEqual(load.required_cache(5000), 2250)
        self.assertEqual(load.cache_count('TPS 20.00 | overworld cache 2250 chunks 40000 bytes'), 2250)
        self.assertIsNone(load.cache_count('TPS 20.00 | nether cache 2250 chunks 40000 bytes'))
        self.assertIsNone(load.cache_count('TPS 20.00 | overworld cache busy'))

    def test_spread_is_restricted_to_loopback_and_bounded(self):
        args = load.parse_args(['--scenario', 'spread', '--clients', '5000'])
        self.assertEqual((args.clients, args.stagger_ms, args.warmup_seconds), (5000, 50, 5))
        for options in [['--clients', '5001'], ['--host', '192.168.10.1'], ['--host', 'localhost'],
                        ['--stagger-ms', '0'], ['--warmup-seconds', 'nan']]:
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                load.parse_args(['--scenario', 'spread', *options])

    def test_spread_has_twenty_rays_per_center_and_stays_inside_preloaded_chunk(self):
        centers = {load.spread_center(i) for i in range(5000)}
        self.assertEqual(len(centers), 250)
        self.assertEqual(load.spread_center(0), (8.5, 64.0, 8.5))
        self.assertEqual(load.spread_center(4999), (584.5, 64.0, 968.5))
        self.assertEqual(len({load.spread_position(i, 4.) for i in range(20)}), 20)
        for i in range(5000):
            x, y, z = load.spread_center(i)
            self.assertEqual(load.spread_position(i, 8.), (x, y, z))
            tx, ty, tz = load.spread_position(i, 4.)
            self.assertEqual((tx // 16, ty, tz // 16), (x // 16, y, z // 16))
            self.assertAlmostEqual(math.hypot(tx - x, tz - z), 5.)

    def test_spread_requires_nine_distinct_chunks_in_the_expected_neighborhood(self):
        args = load.parse_args(['--scenario', 'spread'])
        client = load.Client(args, 0, {'clients': []})
        client.position = client.spawn = load.spread_center(0)
        client.loaded = {(x, z) for x in (-1, 0, 1) for z in (-1, 0, 1)}
        self.assertTrue(client.spread_ready())
        client.current_batch = 9
        self.assertFalse(client.spread_ready())
        client.current_batch = None
        client.loaded.remove((1, 1))
        client.loaded.add((4, 4))
        self.assertFalse(client.spread_ready())
        client.loaded.add((1, 1))
        client.position = (0.5, 64., 0.5)
        self.assertFalse(client.spread_ready())

    def test_signed_varints_and_negative_block_coordinates(self):
        for number in [0, 127, 128, 777, -1, -(2**31), 2**31 - 1]:
            self.assertEqual(load.Cursor(load.varint(number)).varint(), number)
        for position in [(-17, -64, -33), (29_999_999, 319, -29_999_999)]:
            self.assertEqual(load.unpack_position(load.pack_position(position)), position)
        for bad in [b'\x80', b'\xff\xff\xff\xff\x7f', b'\x80' * 6]:
            with self.assertRaises(ValueError):
                load.Cursor(bad).varint()

    def test_compression_is_bounded_and_rejects_trailing_data(self):
        for threshold in [None, 0, 256]:
            for packet in [b'\x03', b'\x07' + b'x' * 1024]:
                wire = load.encode_frame(packet, threshold)
                view = load.Cursor(wire)
                body = view.take(view.varint())
                self.assertEqual(load.decode_frame(body, threshold), packet)
        for body in [load.varint(2_097_152), b'\x00' + b'x' * 256,
                     load.varint(256) + zlib.compress(b'x' * 256) + b'junk',
                     load.varint(256) + zlib.compress(b'x' * 10000)]:
            with self.assertRaises(ValueError):
                load.decode_frame(body, 256)

    def test_chunk_columns_use_26_3_implicit_packed_array_lengths(self):
        columns = load.chunk_columns(flat_chunk(-1, 0), [(-3, 2), (1, 2)])
        self.assertEqual(set(columns), {(-3, 2)})
        self.assertEqual(columns[(-3, 2)][127:130], [1, 0, 0])
        self.assertEqual(load.safe_floor(columns[(-3, 2)]), 64)
        with self.assertRaises(ValueError):
            load.chunk_columns(flat_chunk()[:-1], [(0, 0)])

    def test_indirect_and_global_palettes_unpack_without_word_straddling(self):
        encoded = b'\x04\x02\x00\x01' + struct.pack('>Q', 0x1010101010101010)
        self.assertEqual(load.palette_values(load.Cursor(encoded), 16, 8), [0, 1] * 8)
        encoded = b'\x09' + struct.pack('>QQ', sum(i << (9*i) for i in range(7)), 7)
        self.assertEqual(load.palette_values(load.Cursor(encoded), 8, 8), list(range(8)))

    def test_limits_and_loopback_only(self):
        self.assertEqual(load.parse_args([]).clients, 16)
        self.assertEqual(load.parse_args([]).duration, 60)
        for arguments in [['--clients', '65'], ['--duration', '601'], ['--move-hz', '21'],
                          ['--host', 'example.com'], ['--host', '192.168.1.1'],
                          ['--host', '0.0.0.0'], ['--duration', 'nan']]:
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                load.parse_args(arguments)

    def test_large_local_cohorts_are_bounded_and_never_edit(self):
        args = load.parse_args(['--clients', '1000', '--scenario', 'idle'])
        self.assertEqual(args.clients, 1000)
        crowd = load.parse_args(['--clients', '1000', '--scenario', 'crowd', '--move-hz', '1'])
        self.assertEqual(crowd.clients, 1000)
        for scenario, count in [('idle', 1001), ('crowd', 1001), ('mixed', 65), ('move', 65), ('edit', 65)]:
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                load.parse_args(['--clients', str(count), '--scenario', scenario])

    def test_lanes_keep_build_targets_outside_every_client_body(self):
        for index in range(64):
            anchor, target = load.lane(index, (0.5, 64, 0.5))
            self.assertLess(abs(anchor[0]), 17)
            self.assertLess(abs(anchor[1]), 17)
            for other in range(64):
                body, _ = load.lane(other, (0.5, 64, 0.5))
                self.assertFalse(abs(body[0] + .5 - (target[0] + .5)) < 1.1
                                 and abs(body[1] + .5 - (target[1] + .5)) < 1.1)


class WireTests(unittest.IsolatedAsyncioTestCase):
    async def test_spread_retries_only_local_socket_exhaustion_before_login(self):
        opts = load.parse_args(['--scenario', 'spread'])
        client = load.Client(opts, 0, {})
        busy = OSError('socket resources')
        busy.winerror = 10055
        with patch.object(asyncio, 'open_connection', side_effect=[busy, ('reader', 'writer')]) as dial:
            self.assertEqual(await client.open_connection(), ('reader', 'writer'))
            self.assertEqual(dial.await_count, 2)
            self.assertEqual(client.socket_retries, 1)
        with patch.object(asyncio, 'open_connection', side_effect=ConnectionRefusedError()) as dial:
            with self.assertRaises(ConnectionRefusedError):
                await client.open_connection()
            self.assertEqual(dial.await_count, 1)
        with patch.object(asyncio, 'open_connection', side_effect=busy) as dial, patch.object(asyncio, 'sleep'):
            with self.assertRaises(OSError):
                await client.open_connection()
            self.assertEqual(dial.await_count, 4)

    async def test_spread_game_clock_uses_only_leader_samples_inside_movement(self):
        opts = load.parse_args(['--scenario', 'spread', '--duration', '10'])
        shared = {}
        leader = load.Client(opts, 0, shared)
        follower = load.Client(opts, 1, shared)
        first = 2 ** 40 + 25
        with patch.object(load, 'time') as clock:
            await leader.handle_play(115, struct.pack('>qB', 1, 0))
            shared['started'] = 100.0
            for elapsed, ticks in [(-0.25, 2), (0.25, first), (1.0, first + 20),
                                   (3.25, first + 50), (10.0, first + 100), (15., first + 200)]:
                clock.monotonic.return_value = shared['started'] + elapsed
                await leader.handle_play(115, struct.pack('>qB', ticks, 0))
                await follower.handle_play(115, struct.pack('>qB', ticks + 1000, 0))
            leader.closing = True
            clock.monotonic.return_value = 109.5
            await leader.handle_play(115, struct.pack('>qB', first + 300, 0))
        self.assertIsNone(follower.game_clock_report())
        self.assertEqual(leader.clock_trace, [(0.25, first), (1.0, first + 20), (3.25, first + 50)])
        self.assertEqual(leader.game_clock_report(), {
            'samples': 3, 'first_elapsed_seconds': 0.25, 'last_elapsed_seconds': 3.25,
            'first_game_tick': first, 'last_game_tick': first + 50, 'tick_delta': 50,
            'elapsed_seconds': 3., 'tps': 50 / 3,
        })

    async def test_spread_game_clock_requires_elapsed_time_and_monotonic_ticks(self):
        opts = load.parse_args(['--scenario', 'spread'])
        leader = load.Client(opts, 0, {'started': 0.0})
        with patch.object(load, 'time') as clock:
            clock.monotonic.return_value = 0.5
            self.assertIsNone(leader.game_clock_report())
            await leader.handle_play(115, struct.pack('>qB', 40, 0))
            self.assertIsNone(leader.game_clock_report())
            await leader.handle_play(115, struct.pack('>qB', 60, 0))
            self.assertIsNone(leader.game_clock_report())
            clock.monotonic.return_value = 1.5
            await leader.handle_play(115, struct.pack('>qB', 50, 0))
            self.assertIsNone(leader.game_clock_report())
            with self.assertRaises(ValueError):
                await leader.handle_play(115, bytes(7))

    async def test_spread_uses_only_the_designated_second_worker_clock(self):
        opts = load.parse_args(['--scenario', 'spread', '--duration', '10'])
        shared = {'started': 100., 'clock_index': 2}
        observer, other = (load.Client(opts, index, shared) for index in (2, 18))
        with patch.object(load, 'time') as clock:
            for elapsed, ticks in [(0.25, 100), (1.25, 120)]:
                clock.monotonic.return_value = shared['started'] + elapsed
                for client in (observer, other):
                    await client.handle_play(115, struct.pack('>qB', ticks, 0))
        self.assertEqual(observer.game_clock_report()['tps'], 20)
        self.assertEqual(other.clock_trace, [])

    async def test_join_profiles_check_every_member_and_reject_truncation(self):
        opts = load.parse_args(['--scenario', 'spread', '--clients', '1'])
        shared = {'names': {'ZLoad263_00'}, 'foreign_player': False}
        client = load.Client(opts, 0, shared)
        first = bytes(16) + load.string('ZLoad263_00') + b'\x00\x01\x01\x00\x01'
        second = (bytes(16) + load.string('Unexpected') + b'\x01' + load.string('key')
                  + load.string('value') + b'\x01' + load.string('sig')
                  + b'\x01\x01' + load.varint(1024) + b'\x01')
        await client.handle_play(71, b'\x9d\x02' + first + first)
        self.assertFalse(shared['foreign_player'])
        await client.handle_play(71, b'\x9d\x02' + first + second)
        self.assertTrue(shared['foreign_player'])
        with self.assertRaises(ValueError):
            await client.handle_play(71, b'\x9d\x02' + first + second[:-1])

    async def test_spread_cannot_start_on_a_despawned_mob(self):
        args = load.parse_args(['--scenario', 'spread', '--require-mobs', '--warmup-seconds', '0'])
        client = load.Client(args, 1, {})
        client.joined = True
        client.position = client.spawn = load.spread_center(1)
        client.loaded = {(x, z) for x in (-1, 0, 1) for z in (-1, 0, 1)}
        await client.handle_play(1, spawn_packet(12, 101))
        await client.handle_play(78, b'\x01\x0c')
        status = {}
        gate = asyncio.create_task(load.spread_gate(args, [client], None, status))
        await asyncio.sleep(.05)
        self.assertNotIn('movement_start_utc', status)
        await client.handle_play(1, spawn_packet(13, 30))
        await asyncio.wait_for(gate, 2)
        self.assertEqual(status['visible_mob_ids'], {13})
        self.assertEqual(client.mobs_at_start, 1)

    async def test_spread_counts_live_mobs_and_excludes_players_items_and_removed_mobs(self):
        args = load.parse_args(['--scenario', 'spread', '--require-mobs'])
        client = load.Client(args, 0, {})
        for entity, kind in [(10, 159), (11, 72), (12, 101), (13, 154)]:
            await client.handle_play(1, spawn_packet(entity, kind))
        self.assertEqual(set(client.visible_mobs), {12, 13})
        await client.handle_play(78, b'\x02\x0a\x0c')
        self.assertEqual(set(client.visible_mobs), {13})
        await client.handle_play(1, spawn_packet(13, 159))
        self.assertFalse(client.visible_mobs)
        self.assertEqual(client.mob_spawn_packets, 2)
        for packet in [spawn_packet(15, 101)[:-1], spawn_packet(15, 101) + b'x',
                       spawn_packet(0, 101), spawn_packet(16, 101, x=math.nan)]:
            with self.assertRaises(ValueError):
                await client.handle_play(1, packet)
        self.assertFalse(client.visible_mobs)

    async def test_spread_memory_pressure_cancels_pending_logins_and_closes_sockets(self):
        args = load.parse_args(['--scenario', 'spread', '--clients', '10'])
        with patch.object(load, 'available_mib', return_value=load.MIN_FREE_MIB - 1):
            results, _, interrupted, _, status = await asyncio.wait_for(
                load.run_group(args, range(10)), 2)
        self.assertTrue(interrupted)
        self.assertIn('MiB available', status['error'])
        self.assertNotIn('worker_cpu', status)
        self.assertTrue(all(c['connection_closed'] and not c['movement_packets'] for c in results))

    async def test_spread_checks_cache_and_all_workers_before_movement(self):
        await self.run_spread_fixture(1, False)

    async def test_spread_requires_visible_mob_in_any_worker_and_uses_shared_view(self):
        await self.run_spread_fixture(8, True)

    async def run_spread_fixture(self, radius, require_mobs):
        joined = set()
        commands = []
        moves = set()
        game_ticks = 0
        failures = []

        async def server(reader, writer):
            nonlocal game_ticks
            async def receive():
                return await load.read_frame(reader, None, load.Metrics())

            def send(kind, body=b''):
                writer.write(load.encode_frame(load.varint(kind) + body, None))

            try:
                await receive()
                name = load.Cursor((await receive())[1:]).string(16)
                index = int(name.split('_')[1])
                x, y, z = load.spread_center(index)
                send(2)
                self.assertEqual(await receive(), b'\x03')
                send(3)
                self.assertEqual(await receive(), b'\x03')
                send(50)
                send(73, b'\x01' + struct.pack('>ddd', x, y, z) + bytes(36))
                send(12)
                offsets = range(-radius, radius + 1)
                for dx in offsets:
                    for dz in offsets:
                        send(46, struct.pack('>ii', int(x) // 16 + dx, int(z) // 16 + dz))
                send(11, load.varint((2 * radius + 1) ** 2))
                if require_mobs and index in (1, 3):
                    # The same pig is visible only in the non-leader worker.
                    send(1, spawn_packet(500, 101))
                self.assertEqual((await receive())[0], 0)
                self.assertEqual((await receive())[0], 11)
                self.assertEqual((await receive())[0], 44)
                joined.add(index)
                while True:
                    packet = await receive()
                    if packet[0] == 7:
                        self.assertEqual(index, 0)
                        self.assertEqual(load.Cursor(packet[1:]).string(16), 'tps')
                        commands.append(index)
                        required = 18 if radius == 1 else 357
                        cache = {1: 'busy', 2: f'{required - 1} chunks 12000 bytes'}.get(
                            len(commands), f'{required} chunks 12345 bytes')
                        text = f'TPS 20 | overworld cache {cache}'.encode()
                        send(124, b'\x08' + struct.pack('>H', len(text)) + text)
                    else:
                        self.assertEqual(packet[0], 31)
                        if index == 0:
                            game_ticks += 20
                            send(115, struct.pack('>qB', game_ticks, 0))
                        if index == 1:
                            send(115, struct.pack('>qB', 10000 + game_ticks, 0))
                        self.assertEqual(len(joined), 33)
                        self.assertGreaterEqual(len(commands), 4)
                        px, py, pz = struct.unpack('>ddd', packet[1:25])
                        self.assertEqual(py, y)
                        self.assertLessEqual(math.hypot(px - x, pz - z), 5.00001)
                        moves.add(index)
            except asyncio.IncompleteReadError as error:
                if error.partial:
                    failures.append(error)
            except Exception as error:
                failures.append(error)
            finally:
                writer.close()
                await writer.wait_closed()

        if load.available_mib() < 3072:
            self.skipTest('the spread client requires 3 GiB free before launch')
        listener = await asyncio.start_server(server, '127.0.0.1', 0)
        async with listener:
            with tempfile.TemporaryDirectory() as directory:
                output = Path(directory) / 'load.json'
                ready = Path(directory) / 'ready.json'
                client = await asyncio.create_subprocess_exec(
                    sys.executable, str(Path(load.__file__)), '--port', str(listener.sockets[0].getsockname()[1]),
                    '--clients', '33', '--scenario', 'spread', '--move-hz', '5', '--duration', '1',
                    '--warmup-seconds', '0.05', '--stagger-ms', '10', '--output', str(output),
                    '--view-distance', str(radius), *(['--require-mobs'] if require_mobs else []),
                    '--ready-file', str(ready), stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
                try:
                    out, err = await asyncio.wait_for(client.communicate(), 30)
                finally:
                    if client.returncode is None:
                        client.kill()
                        await client.wait()
                self.assertFalse(failures)
                self.assertEqual(client.returncode, 0, (out, err))
                report = json.loads(output.read_text(encoding='utf-8'))
                self.assertEqual(report['client_processes'], min(2, load.os.cpu_count() or 1))
                self.assertEqual(report['spread']['loaded_clients'], 33)
                clock = report['spread']['game_clock']
                self.assertGreaterEqual(clock['samples'], 2)
                trace = report['spread']['clock_trace']
                self.assertEqual(len(trace), clock['samples'])
                self.assertEqual(trace[0], [clock['first_elapsed_seconds'], clock['first_game_tick']])
                self.assertEqual(trace[-1], [clock['last_elapsed_seconds'], clock['last_game_tick']])
                self.assertEqual(clock['first_game_tick'], 20)
                self.assertEqual(clock['tick_delta'], 20 * (clock['samples'] - 1))
                self.assertAlmostEqual(clock['tps'], clock['tick_delta'] / clock['elapsed_seconds'])
                secondary = report['spread']['worker_clocks']
                self.assertEqual(len(secondary), report['client_processes'] - 1)
                for extra in secondary:
                    self.assertEqual(extra['worker'], 1)
                    self.assertGreaterEqual(extra['game_clock']['first_game_tick'], 10000)
                    self.assertEqual(len(extra['clock_trace']), extra['game_clock']['samples'])
                cpu = report['spread']['worker_cpu']
                self.assertEqual([entry['worker'] for entry in cpu], list(range(report['client_processes'])))
                self.assertEqual(sum(entry['clients'] for entry in cpu), 33)
                for entry in cpu:
                    self.assertGreaterEqual(entry['cpu_seconds'], 0)
                    self.assertGreaterEqual(entry['wall_seconds'], 1)
                    self.assertAlmostEqual(entry['cpu_pct_one_core'],
                                           100 * entry['cpu_seconds'] / entry['wall_seconds'], places=2)
                required = 18 if radius == 1 else 357
                self.assertEqual(report['spread']['cache_before_movement'], required)
                self.assertFalse(report['spread']['unexpected_chunk_packets'])
                self.assertGreater(report['spread']['measurement_wire_bytes_sent'], 0)
                self.assertLess(report['spread']['measurement_wire_bytes_sent'], report['wire_bytes_sent'])
                marker = json.loads(ready.read_text())
                self.assertEqual(marker['cached_chunks'], required)
                if require_mobs:
                    self.assertEqual(marker['chunks_per_client'], 289)
                    self.assertEqual(marker['mob_observers'], 2)
                    self.assertEqual(report['spread']['mob_observers_at_start'], 2)
                    self.assertEqual(report['spread']['visible_mobs_at_start'], 1)
                    self.assertEqual(report['spread']['mob_spawn_packets'], 2)
                    self.assertTrue(all(c['chunks'] == 289 for c in report['clients']))
                self.assertEqual(moves, set(range(33)))

    async def test_spread_rejects_late_terrain_packets_and_foreign_positions(self):
        client = load.Client(load.parse_args(['--scenario', 'spread']), 0, {'started': 1})
        for kind in (11, 12, 38, 46):
            with self.assertRaisesRegex(ValueError, 'unexpected terrain'):
                await client.handle_play(kind, b'')
        self.assertEqual(client.unexpected_chunk_packets, 4)
        with self.assertRaisesRegex(ValueError, 'unexpected spread teleport'):
            await client.handle_play(73, b'\x01' + bytes(60))

    async def test_crowd_rejects_bad_lengths_compression_and_partial_eof(self):
        args = load.parse_args(['--scenario', 'crowd'])
        for bad, reason in [(b'\x00', 'invalid frame size'),
                            (b'\x80\x80\x80', 'invalid frame size'),
                            (b'\x03\x00\x23', 'IncompleteReadError'),
                            (b'\x03\x00\x23\x00', 'uncompressed packet above threshold')]:
            client = load.Client(args, 0, {'clients': []})
            client.phase = 'play'
            client.reader = asyncio.StreamReader()
            client.threshold = 2
            client.reader.feed_data(bad)
            client.reader.feed_eof()
            await client.receive()
            self.assertIn(reason, client.disconnect)
            self.assertEqual(client.metrics.received, {})

    async def test_crowd_preserves_split_frames_and_validates_packet_bounds(self):
        args = load.parse_args(['--scenario', 'crowd'])
        for threshold in (None, 0, 256):
            client = load.Client(args, 0, {'clients': []})
            client.phase = 'play'
            client.reader = asyncio.StreamReader()
            client.threshold = threshold
            packets = [load.varint(35) + b'\x00' * 36, load.varint(85) + b'\x01\x00',
                       load.varint(101) + b'\x01\xff', load.varint(104) + bytes(8),
                       load.varint(71) + b'\x10\x02' + bytes(34),
                       load.varint(50) + bytes(range(200))]
            frames = b''.join(load.encode_frame(packet, threshold) for packet in packets)
            task = asyncio.create_task(client.receive())
            for byte in frames:
                client.reader.feed_data(bytes([byte]))
                await asyncio.sleep(0)
            client.reader.feed_data(frames + load.encode_frame(load.varint(144), threshold))
            client.reader.feed_eof()
            await task
            self.assertTrue(client.logged_in)
            self.assertIn('invalid play packet identifier 144', client.disconnect)
            self.assertEqual(client.metrics.received, {f'play:{k}': 2 for k in (35, 85, 101, 104, 71, 50)})
            self.assertEqual(client.metrics.payload_rx, 2 * sum(map(len, packets)) + 2)
            self.assertEqual(client.metrics.wire_rx, 2 * len(frames) + len(load.encode_frame(load.varint(144), threshold)))

    async def test_crowd_moves_near_spawn_without_inventory_or_edit_packets(self):
        packets = []
        finished = asyncio.Event()

        async def server(reader, writer):
            try:
                metrics = load.Metrics()
                while True:
                    frame = await load.read_frame(reader, None, metrics)
                    packets.append(load.Cursor(frame).varint())
            except asyncio.IncompleteReadError as error:
                self.assertEqual(error.partial, b'')
            finally:
                writer.close()
                await writer.wait_closed()
                finished.set()

        listener = await asyncio.start_server(server, '127.0.0.1', 0)
        async with listener:
            args = load.parse_args(['--duration', '1', '--move-hz', '3', '--scenario', 'crowd'])
            client = load.Client(args, 1, {'clients': []})
            client.phase = 'play'
            client.joined = True
            client.spawn = (0.5, 64., 0.5)
            client.loaded.add((0, 0))
            client.reader, client.writer = await asyncio.open_connection(*listener.sockets[0].getsockname())
            await client.workload(load.time.monotonic())
            await asyncio.wait_for(finished.wait(), 3)
            self.assertGreater(client.moves, 0)
            self.assertEqual(packets, [31] * client.moves)
            self.assertIsNone(client.failure)

    async def test_keepalive_arriving_after_client_eof_does_not_write_to_closed_side(self):
        finished = asyncio.Event()

        async def server(reader, writer):
            try:
                await reader.read()
                writer.write(load.encode_frame(load.varint(45) + bytes(8), None))
                await writer.drain()
            finally:
                writer.close()
                await writer.wait_closed()
                finished.set()

        listener = await asyncio.start_server(server, '127.0.0.1', 0)
        async with listener:
            client = load.Client(load.parse_args([]), 0, {'clients': []})
            client.phase = 'play'
            client.reader, client.writer = await asyncio.open_connection(*listener.sockets[0].getsockname())
            client.reader_task = asyncio.create_task(client.receive())
            try:
                await client.close()
                await asyncio.wait_for(finished.wait(), 3)
                self.assertEqual(client.metrics.received['play:45'], 1)
                self.assertEqual(client.metrics.sent['play:28'], 0)
                self.assertEqual(client.keepalives, 0)
                self.assertTrue(client.closed)
                self.assertIsNone(client.close_error)
                self.assertIsNone(client.disconnect)
            finally:
                client.writer.close()
                await client.writer.wait_closed()

    async def test_invalid_packet_ids_cannot_grow_metric_keys(self):
        for phase, invalid in [('login', 6), ('configuration', 21), ('play', 144), ('play', -1)]:
            client = load.Client(load.parse_args(['--duration', '1']), 0, {'clients': []})
            client.phase = phase
            client.reader = asyncio.StreamReader()
            client.reader.feed_data(load.encode_frame(load.varint(invalid), None))
            with self.assertRaises(ValueError):
                await client.read()
            self.assertEqual(client.metrics.received, {})

    async def test_fragmented_frame_and_eof_account_for_actual_bytes(self):
        reader = asyncio.StreamReader()
        packet = b'\x7c' + b'A' * 2000
        wire = load.encode_frame(packet, 256)
        async def feed():
            for byte in wire:
                reader.feed_data(bytes([byte]))
                await asyncio.sleep(0)
        metrics = load.Metrics()
        task = asyncio.create_task(feed())
        self.assertEqual(await load.read_frame(reader, 256, metrics), packet)
        await task
        self.assertEqual(metrics.wire_rx, len(wire))
        reader.feed_data(b'\x03x')
        reader.feed_eof()
        with self.assertRaises(asyncio.IncompleteReadError):
            await load.read_frame(reader, None, metrics)
        self.assertEqual(metrics.wire_rx, len(wire) + 2)

    async def test_ack_without_matching_update_is_not_a_success(self):
        client = load.Client(load.parse_args(['--duration', '1']), 0, {'clients': []})
        client.pending_edit = {'sequence': 1, 'position': (2, 64, 0), 'expected': 1,
                               'seen': False, 'rejection': None, 'sent': 0,
                               'future': asyncio.get_running_loop().create_future()}
        await client.handle_play(4, b'\x01')
        self.assertFalse(client.pending_edit['future'].result()['ok'])

    async def test_chunk_unload_removes_permission_to_move_or_edit_there(self):
        client = load.Client(load.parse_args(['--duration', '1']), 0, {'clients': []})
        client.loaded.add((-2, 3))
        await client.handle_play(38, struct.pack('>ii', 3, -2))
        self.assertNotIn((-2, 3), client.loaded)
        with self.assertRaises(ValueError):
            await client.move((-31.5, 64.0, 48.5))

    async def test_truncated_play_packet_records_disconnect_instead_of_losing_reader(self):
        client = load.Client(load.parse_args(['--duration', '1']), 0, {'clients': []})
        client.phase = 'play'
        client.reader = asyncio.StreamReader()
        client.current_batch = 0
        client.reader.feed_data(load.encode_frame(b'\x2e\x00', None))
        client.reader.feed_eof()
        await client.receive()
        self.assertIn('truncated packet', client.disconnect)
        self.assertTrue(client.stop.is_set())

    async def test_login_rejection_preserves_actual_reason_and_closes_connection(self):
        closed = asyncio.Event()
        failures = []
        async def server(reader, writer):
            try:
                metrics = load.Metrics()
                await load.read_frame(reader, None, metrics)
                await load.read_frame(reader, None, metrics)
                text = b'Java-compatible client connections are disabled on this server.'
                writer.write(load.encode_frame(b'\x00' + load.string('{"text":"' + text.decode() + '"}'), None))
                await writer.drain()
                await asyncio.wait_for(reader.read(), 3)
            except Exception as error:
                failures.append(error)
            finally:
                writer.close()
                await writer.wait_closed()
                closed.set()
        listener = await asyncio.start_server(server, '127.0.0.1', 0)
        try:
            with tempfile.TemporaryDirectory() as directory:
                args = load.parse_args(['--clients', '1', '--duration', '1', '--port', str(listener.sockets[0].getsockname()[1]), '--output', str(Path(directory) / 'report.json')])
                report = await load.run(args)
                self.assertEqual(report['joined'], 0)
                self.assertEqual(report['failed_clients'], 1)
                self.assertIn('Java-compatible client connections are disabled', report['clients'][0]['join_or_workload_failure'])
                self.assertTrue(report['all_connections_closed'])
                await asyncio.wait_for(closed.wait(), 3)
                self.assertEqual(failures, [])
        finally:
            listener.close()
            await listener.wait_closed()

    async def test_missing_empty_and_mismatched_initial_batches_do_not_complete_join(self):
        for actual, declared in [(None, 1), (0, 0), (1, 2)]:
            client = load.Client(load.parse_args(['--duration', '1']), 0, {'clients': []})
            client.current_batch = actual
            with self.assertRaises(ValueError):
                await client.handle_play(11, load.varint(declared))
            self.assertEqual(client.batches, 0)

    async def test_close_timeout_aborts_transport_and_is_not_reported_as_clean_close(self):
        class Writer:
            def __init__(self):
                self.transport = self
                self.aborted = False
            def close(self):
                pass
            async def wait_closed(self):
                raise asyncio.TimeoutError()
            def abort(self):
                self.aborted = True
        client = load.Client(load.parse_args(['--duration', '1']), 0, {'clients': []})
        client.writer = Writer()
        await client.close()
        await client.close()
        self.assertTrue(client.writer.aborted)
        self.assertFalse(client.closed)
        self.assertEqual(client.close_error, 'TimeoutError')


if __name__ == '__main__':
    unittest.main()
