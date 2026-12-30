import argparse
import json
import os
from pathlib import Path
import queue
import shutil
import subprocess
import tempfile
import threading
import unittest
import zipfile
import uuid

ROOT = Path(__file__).resolve().parents[3]
JAVA = None
FIXTURES = None


class Host:
    def __init__(self, java_args=(), paper=False):
        libraries = ROOT / "libraries"
        paths = [libraries / "zerqon-java-host-0.0.1.jar"]
        if paper:
            paths.extend(sorted((ROOT / "libraries/paper").glob("*.jar")))
        paths.append(libraries / "gson-2.13.2.jar")
        cp = os.pathsep.join(map(str, paths))
        self.process = subprocess.Popen([JAVA, "-Xms16M", "-Xmx128M", *java_args, "-cp", cp, "io.github.teighto.zerqon.host.PluginHost"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8")
        self.process.stdin.reconfigure(newline="\n")
        self.lines = queue.Queue()
        self.errors = []
        self.reader = threading.Thread(target=self.read_output, daemon=True)
        self.reader.start()
        self.logger = threading.Thread(target=self.read_errors, daemon=True)
        self.logger.start()

    def read_output(self):
        for line in self.process.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def read_errors(self):
        for line in self.process.stderr:
            self.errors.append(line)

    def request(self, native=None, **request):
        self.process.stdin.write(json.dumps(request) + "\n")
        self.process.stdin.flush()
        effects = []
        while True:
            line = self.lines.get(timeout=10)
            if line is None:
                raise AssertionError("host exited: " + "".join(self.errors))
            response = json.loads(line)
            if response.get("kind") == "paper_effects":
                effects.extend(response["effects"])
                continue
            if response.get("kind") not in ("native_call", "paper_call"):
                break
            if native is None:
                raise AssertionError("unexpected native query: " + line)
            result = native(response)
            self.process.stdin.write((result if isinstance(result, str) else json.dumps(result)) + "\n")
            self.process.stdin.flush()
        if response["id"] != request["id"]:
            raise AssertionError("mismatched request id")
        if effects:
            response["effects"] = effects + response["effects"]
        return response

    def close(self):
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait(timeout=10)
        self.reader.join(timeout=2)
        self.logger.join(timeout=2)
        for stream in (self.process.stdin, self.process.stdout, self.process.stderr):
            stream.close()


class HostTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.plugins = Path(self.directory.name)
        shutil.copy(ROOT / "dist/hello-java-plugin-0.0.1.jar", self.plugins / "hello.jar")
        self.host = Host()
        self.addCleanup(self.directory.cleanup)
        self.addCleanup(self.host.close)

    def load(self):
        return self.host.request(id=1, op="load", directory=str(self.plugins), server_version="0.0.1")

    def test_anvil_listener_can_change_price_and_veto_take(self):
        self.add_fixture("anvil", "AnvilPlugin")
        self.assertTrue(self.load()["ok"])
        request = dict(op="anvil", uuid=str(uuid.uuid4()), item="minecraft:diamond_sword",
                       cost=100, creative=False, enchantments=100)
        preview = self.host.request(id=2, take=False, **request)
        self.assertTrue(preview["ok"], preview)
        self.assertEqual([(r["name"], r["anvil_cost"]) for r in preview["results"]], [("anvil", 42)])
        take = self.host.request(id=3, take=True, **request)
        self.assertEqual(take["results"][0]["anvil_cost"], 0)
        request["cost"] = -1
        self.assertFalse(self.host.request(id=4, take=False, **request)["ok"])
        self.assertTrue(self.host.request(id=5, op="list")["ok"])

    def test_protocol_v2_negotiates_without_changing_legacy_plugin_results(self):
        hello = self.host.request(id=1, op="hello", min_protocol=2, max_protocol=2)
        self.assertEqual(hello, {"id": 1, "ok": True, "results": [], "protocol": 2, "capabilities": ["native_queries"]})
        loaded = self.host.request(id=2, op="load", directory=str(self.plugins), server_version="0.0.1")
        self.assertTrue(loaded["ok"])
        response = self.host.request(id=3, op="event", plugin="hello", event={"event": "command", "sender": "teighto", "sender_kind": "player", "command": "jhello", "args": []})
        self.assertEqual(response["results"][0]["actions"], [{"action": "reply", "message": "Hello, teighto! This plugin uses the Zerqon Java API."}])

    def test_protocol_negotiation_rejects_late_duplicate_and_unsupported_requests(self):
        for request in [{"id": 1, "op": "hello", "min_protocol": 3, "max_protocol": 4}, {"id": 2, "op": "hello", "min_protocol": 2, "max_protocol": 1}]:
            self.assertFalse(self.host.request(**request)["ok"])
        self.assertTrue(self.host.request(id=3, op="hello", min_protocol=2, max_protocol=2)["ok"])
        self.assertFalse(self.host.request(id=4, op="hello", min_protocol=2, max_protocol=2)["ok"])
        self.host.close()
        self.host = Host()
        self.addCleanup(self.host.close)
        self.load()
        self.assertFalse(self.host.request(id=2, op="hello", min_protocol=2, max_protocol=2)["ok"])

    def test_hello_example_exposes_native_snapshot_with_legacy_fallback(self):
        self.load()
        command = {"event": "command", "sender": "teighto", "sender_kind": "player", "command": "jserver", "args": []}
        legacy = self.host.request(id=2, op="event", plugin="hello", event=command)
        self.assertEqual(legacy["results"][0]["actions"], [{"action": "reply", "message": "Native server queries are unavailable (protocol 2 required)"}])
        self.host.close()
        self.host = Host()
        self.addCleanup(self.host.close)
        self.assertTrue(self.host.request(id=1, op="hello", min_protocol=2, max_protocol=2)["ok"])
        loaded = self.host.request(id=2, op="load", directory=str(self.plugins), server_version="0.0.1")
        self.assertIn({"action": "register_command", "name": "jserver", "description": "Show the native server snapshot", "permission": None}, loaded["results"][0]["actions"])
        native = self.host.request(native=self.native_result, id=3, op="event", plugin="hello", event=command)
        self.assertEqual(native["results"][0]["actions"], [{"action": "reply", "message": "Zerqon 0.0.1 | Minecraft 26.3 | Players 3/100 | Tick 42"}])

    def add_fixture(self, name, class_name="FaultyPlugin", api="1"):
        with zipfile.ZipFile(self.plugins / f"{name}.jar", "w") as jar:
            jar.writestr("META-INF/MANIFEST.MF", f"Manifest-Version: 1.0\nZerqon-Plugin: io.github.teighto.zerqon.fixtures.{class_name}\nZerqon-API: {api}\n\n")
            for file in FIXTURES.rglob("*.class"):
                jar.write(file, file.relative_to(FIXTURES).as_posix())

    def native_ready(self):
        self.add_fixture("native", "NativeQueryPlugin")
        self.assertTrue(self.host.request(id=1, op="hello", min_protocol=2, max_protocol=2)["ok"])
        self.assertTrue(self.host.request(id=2, op="load", directory=str(self.plugins), server_version="0.0.1")["ok"])

    @staticmethod
    def player_snapshot(session=7, online=True):
        return {"uuid": "11111111-1111-4111-8111-111111111111", "session_id": session, "entity_id": session, "name": "CONSOLE", "world_uuid": "22222222-2222-4222-8222-222222222222", "position": {"x": 1.5, "y": 70.0, "z": -2.5, "yaw": 90.0, "pitch": 12.0}, "operator": False, "online": online}

    @staticmethod
    def world_snapshot():
        return {"uuid": "22222222-2222-4222-8222-222222222222", "name": "world", "key": "minecraft:overworld", "dimension": "minecraft:overworld", "environment": "normal", "min_height": -64, "max_height": 320, "spawn": {"x": 0.5, "y": 64.0, "z": 0.5, "yaw": 0.0, "pitch": 0.0}}

    def read(self, players, identifier=3, worlds=None, answer=None, context=None):
        """Runs the "read" command of the query plugin; returns the reply and the questions it asked."""
        asked = []
        def respond(call):
            operation = call["operation"]
            asked.append(operation["query"])
            if operation["query"] == "online_players": value = {"players": players}
            elif operation["query"] == "worlds": value = {"worlds": worlds or [self.world_snapshot()]}
            else: value = {"player": answer if answer is not None else next((player for player in players if player["uuid"] == operation["uuid"]), None)}
            return self.native_result(call, value=value)
        request = {"id": identifier, "op": "event", "plugin": "native", "event": {"event": "command", "sender": "CONSOLE", "sender_kind": "player", "operator": False, "command": "read", "args": [self.player_snapshot()["uuid"]]}}
        if context is not None: request["context"] = {"player": context}
        return self.host.request(native=respond, **request), asked

    def test_players_and_worlds_are_asked_once_per_event(self):
        self.native_ready()
        for identifier, x in [(3, 1.5), (4, 20.5)]:
            player = self.player_snapshot()
            player["position"]["x"] = x
            response, asked = self.read([player], identifier)
            self.assertEqual(response["results"][0]["actions"], [{"action": "reply", "message": f"1:{x}:{x}:world:-64:320"}])
            self.assertEqual(asked, ["player", "online_players", "worlds"])
        response, asked = self.read([self.player_snapshot()], 5, context=self.player_snapshot())
        self.assertTrue(response["results"][0]["enabled"], response)
        self.assertEqual(asked, ["online_players", "worlds"], "the player of the event is known without asking")

    def test_a_context_that_does_not_match_the_event_is_refused(self):
        self.native_ready()
        for index, change in enumerate([{"name": "other"}, {"operator": True}, {"online": False}, {"session_id": 0}, {"uuid": "bad"}]):
            player = self.player_snapshot()
            player.update(change)
            response, _ = self.read([], 10 + index, context=player)
            self.assertFalse(response["ok"], change)
        self.assertTrue(all(result["enabled"] for result in self.host.request(id=20, op="list")["results"]))

    def test_malformed_player_and_world_results_poison_native_transport(self):
        other = "33333333-3333-4333-8333-333333333333"
        def player(**change): return {**self.player_snapshot(), **change}
        def world(**change): return {**self.world_snapshot(), **change}
        variants = {
            "duplicate_player": {"players": [player(), player()]},
            "duplicate_session": {"players": [player(), player(uuid=other)]},
            "duplicate_entity": {"players": [player(), player(uuid=other, session_id=9)]},
            "offline_player": {"players": [player(online=False)], "answer": player()},
            "duplicate_world": {"worlds": [world(), world()]},
            "bad_height": {"worlds": [world(max_height=-64)]},
            "bad_world_uuid": {"worlds": [world(uuid="00000000-0000-0000-0000-000000000000")]},
            "wrong_player": {"answer": player(uuid=other)},
        }
        for name, change in variants.items():
            with self.subTest(mode=name):
                self.host.close()
                self.host = Host()
                self.addCleanup(self.host.close)
                self.native_ready()
                with self.assertRaises(AssertionError):
                    self.read(**{"players": [player()], **change})
                self.assertNotEqual(self.host.process.wait(timeout=10), 0)

    @staticmethod
    def native_result(call, value=None, error=None):
        if value is None:
            value = {"server_version": "0.0.1", "minecraft_version": "26.3", "protocol": 777, "max_players": 100, "online_players": 3, "tick": 42}
        result = {"ok": True, "value": value} if error is None else {"ok": False, "error": error}
        return {"kind": "native_result", "parent_id": call["parent_id"], "call_id": call["call_id"], "result": result}

    def native_command(self, responder, command="native", request_id=3):
        return self.host.request(native=responder, id=request_id, op="event", plugin="native", event={"event": "command", "sender": "teighto", "sender_kind": "player", "command": command, "args": []})

    def test_native_query_roundtrip_and_non_inherited_thread_context(self):
        self.native_ready()
        calls = []
        def respond(call):
            calls.append(call)
            return self.native_result(call)
        result = self.native_command(respond)
        self.assertEqual(calls, [{"kind": "native_call", "parent_id": 3, "call_id": 1, "plugin": "native", "operation": {"query": "server_snapshot"}}])
        self.assertEqual(result["results"][0]["actions"], [{"action": "reply", "message": "0.0.1:26.3:777:100:3:42"}])
        thread = self.native_command(None, "thread", 4)
        self.assertEqual(thread["results"][0]["actions"], [{"action": "reply", "message": "thread rejected"}])

    def test_native_query_is_explicitly_unavailable_to_legacy_transport(self):
        self.add_fixture("native", "NativeQueryPlugin")
        self.load()
        result = self.native_command(None)
        self.assertEqual(result["results"][0]["actions"], [{"action": "reply", "message": "UNSUPPORTED"}])

    def test_native_service_errors_are_typed_and_do_not_poison_next_query(self):
        self.native_ready()
        calls = []
        def respond(call):
            calls.append(call["call_id"])
            return self.native_result(call, error={"code": "unavailable", "message": "service offline"}) if len(calls) == 1 else self.native_result(call)
        result = self.native_command(respond, "twice")
        self.assertEqual(calls, [1, 2])
        self.assertTrue(result["results"][0]["enabled"])
        self.assertEqual(result["results"][0]["actions"][0]["message"], "0.0.1:26.3:777:100:3:42")

    def test_native_calls_keep_one_sequence_across_lifecycle_plugins(self):
        for name in ["one", "two"]:
            self.add_fixture(name, "NativeLifecyclePlugin")
        self.assertTrue(self.host.request(id=1, op="hello", min_protocol=2, max_protocol=2)["ok"])
        for request in [{"id": 2, "op": "load", "directory": str(self.plugins), "server_version": "0.0.1"}, {"id": 3, "op": "event", "event": {"event": "tick", "tick": 1}}, {"id": 4, "op": "shutdown"}]:
            calls = []
            def respond(call):
                calls.append((call["parent_id"], call["call_id"], call["plugin"]))
                return self.native_result(call)
            self.assertTrue(self.host.request(native=respond, **request)["ok"])
            self.assertEqual(calls, [(request["id"], 1, "one"), (request["id"], 2, "two")])

    def test_native_query_count_is_bounded_even_when_plugin_catches_service_errors(self):
        self.native_ready()
        calls = []
        def respond(call):
            calls.append(call["call_id"])
            return self.native_result(call, error={"code": "capacity", "message": "budget"})
        with self.assertRaises(AssertionError):
            self.native_command(respond, "limit")
        self.assertEqual(calls, list(range(1, 129)))
        self.assertNotEqual(self.host.process.wait(timeout=10), 0)

    def test_mismatched_native_reply_poisons_host_even_if_plugin_catches_exception(self):
        self.native_ready()
        def respond(call):
            result = self.native_result(call)
            result["parent_id"] += 1
            return result
        with self.assertRaises(AssertionError):
            self.native_command(respond, "catch_protocol")
        self.assertNotEqual(self.host.process.wait(timeout=10), 0)

    def test_malformed_native_results_are_fatal_instead_of_fabricating_snapshot(self):
        variants = [
            ("extra", lambda response: response.update(extra=True)),
            ("call", lambda response: response.update(call_id=2)),
            ("kind", lambda response: response.update(kind="response")),
            ("missing", lambda response: response["result"].pop("value")),
            ("ok", lambda response: response["result"].update(ok="true")),
            ("online", lambda response: response["result"]["value"].update(online_players=101)),
            ("capacity", lambda response: response["result"]["value"].update(max_players=0)),
            ("tick", lambda response: response["result"]["value"].update(tick=9223372036854775808)),
            ("control", lambda response: response["result"]["value"].update(server_version="bad\nversion")),
            ("surrogate", lambda response: response["result"]["value"].update(server_version="\ud800")),
            ("version", lambda response: response["result"]["value"].update(server_version="")),
            ("error_code", lambda response: response.update(result={"ok": False, "error": {"code": "UNKNOWN", "message": "bad"}})),
            ("uppercase_code", lambda response: response.update(result={"ok": False, "error": {"code": "UNAVAILABLE", "message": "bad"}})),
            ("empty_error", lambda response: response.update(result={"ok": False, "error": {"code": "unavailable", "message": ""}})),
            ("control_error", lambda response: response.update(result={"ok": False, "error": {"code": "unavailable", "message": "bad\nmessage"}})),
        ]
        for name, mutate in variants:
            with self.subTest(name=name):
                self.host.close()
                self.host = Host()
                self.addCleanup(self.host.close)
                self.native_ready()
                def respond(call):
                    result = self.native_result(call)
                    mutate(result)
                    return result
                with self.assertRaises(AssertionError):
                    self.native_command(respond, "catch_protocol")
                self.assertNotEqual(self.host.process.wait(timeout=10), 0)

    def test_native_result_frame_and_parent_aggregate_are_bounded(self):
        for size, command, expected in [(262_145, "native", 1), (262_144, "aggregate", 5)]:
            self.host.close()
            self.host = Host()
            self.addCleanup(self.host.close)
            self.native_ready()
            calls = []
            def respond(call):
                calls.append(call["call_id"])
                result = json.dumps(self.native_result(call))
                return result + " " * (size - len(result))
            with self.assertRaises((AssertionError, BrokenPipeError, OSError)):
                self.native_command(respond, command)
            self.assertEqual(len(calls), expected)
            self.assertNotEqual(self.host.process.wait(timeout=10), 0)

    def test_real_plugin_command_and_clean_shutdown(self):
        loaded = self.load()
        self.assertTrue(loaded["ok"])
        actions = loaded["results"][0]["actions"]
        self.assertIn({"action": "register_command", "name": "jhello", "description": "A greeting from a Java plugin", "permission": None}, actions)
        response = self.host.request(id=18446744073709551615, op="event", plugin="hello", event={"event": "command", "sender": "teighto", "sender_kind": "player", "command": "jhello", "args": []})
        self.assertEqual(response["results"][0]["actions"], [{"action": "reply", "message": "Hello, teighto! This plugin uses the Zerqon Java API."}])
        shutdown = self.host.request(id=3, op="shutdown")
        self.assertTrue(shutdown["ok"])
        self.assertFalse(shutdown["results"][0]["enabled"])
        self.assertEqual(self.host.process.wait(timeout=10), 0)

    def test_faulty_plugin_is_disabled_without_corrupting_stdout(self):
        self.add_fixture("faulty")
        response = self.load()
        self.assertEqual(len(response["results"]), 2)
        response = self.host.request(id=2, op="event", event={"event": "command", "sender": "console", "sender_kind": "console", "command": "jhello", "args": []})
        results = {entry["name"]: entry for entry in response["results"]}
        self.assertFalse(results["faulty"]["enabled"])
        self.assertIn("fixture failure", results["faulty"]["error"])
        self.assertTrue(results["hello"]["enabled"])
        self.assertEqual(len(results["hello"]["actions"]), 1)
        response = self.host.request(id=3, op="event", event={"event": "tick", "tick": 1})
        self.assertEqual([entry["name"] for entry in response["results"]], ["hello"])
        self.assertTrue(any("fixture plugin stdout" in line for line in self.host.errors))

    def test_rejects_unknown_api_and_keeps_valid_plugins(self):
        self.add_fixture("future", api="2")
        response = self.load()
        results = {entry["name"]: entry for entry in response["results"]}
        self.assertFalse(results["future"]["enabled"])
        self.assertIn("API", results["future"]["error"])
        self.assertTrue(results["hello"]["enabled"])

    def test_rejects_non_zerqon_jars_explicitly(self):
        with zipfile.ZipFile(self.plugins / "paper.jar", "w") as jar:
            jar.writestr("plugin.yml", "name: PaperExample\n")
        response = self.load()
        failed = next(entry for entry in response["results"] if entry["name"] == "paper")
        self.assertFalse(failed["enabled"])
        self.assertIn("Paper bridge unavailable", failed["error"])

    def test_invalid_event_does_not_disable_valid_plugin(self):
        self.load()
        invalid = self.host.request(id=2, op="event", event={"event": "not_real"})
        self.assertFalse(invalid["ok"])
        listing = self.host.request(id=3, op="list")
        self.assertTrue(listing["results"][0]["enabled"])

    def test_duplicate_load_does_not_replace_plugin(self):
        self.load()
        response = self.load()
        self.assertIn("already loaded", response["results"][0]["error"])
        self.assertTrue(response["results"][0]["enabled"])

    def test_oversized_request_exits_without_allocating_unbounded_line(self):
        self.host.process.stdin.write("x" * 65537 + "\n")
        self.host.process.stdin.flush()
        self.assertNotEqual(self.host.process.wait(timeout=10), 0)

    def test_protocol_is_utf8_independent_of_default_stdout_encoding(self):
        self.host.close()
        self.host = Host(["-Dstdout.encoding=US-ASCII"])
        self.addCleanup(self.host.close)
        self.load()
        response = self.host.request(id=2, op="event", plugin="hello", event={"event": "command", "sender": "Привет 😀", "sender_kind": "player", "command": "jhello", "args": []})
        self.assertEqual(response["results"][0]["actions"][0]["message"], "Hello, Привет 😀! This plugin uses the Zerqon Java API.")

    def test_context_classloader_covers_construction_and_callbacks(self):
        self.add_fixture("context", class_name="ContextPlugin")
        response = self.load()
        context = next(entry for entry in response["results"] if entry["name"] == "context")
        self.assertTrue(context["enabled"], context)
        response = self.host.request(id=2, op="event", plugin="context", event={"event": "tick", "tick": 7})
        self.assertTrue(response["results"][0]["enabled"])

    def test_invalid_actions_disable_the_plugin(self):
        for index, command in enumerate(("flood", "long", "surrogate", "register")):
            self.add_fixture(f"bad-{index}")
        self.load()
        for index, command in enumerate(("flood", "long", "surrogate", "register")):
            response = self.host.request(id=index + 2, op="event", plugin=f"bad-{index}", event={"event": "command", "sender": "console", "sender_kind": "console", "command": command, "args": []})
            result = response["results"][0]
            self.assertFalse(result["enabled"], command)
            self.assertEqual(result["actions"], [])
            self.assertIn("error", result)

    def test_duplicate_json_fields_are_rejected(self):
        self.host.process.stdin.write('{"id":1,"op":"list","op":"shutdown"}\n')
        self.host.process.stdin.flush()
        response = json.loads(self.host.lines.get(timeout=10))
        self.assertFalse(response["ok"])
        self.assertIn("duplicate", response["error"])
        self.assertIsNone(self.host.process.poll())

    def test_published_file_names_become_safe_plugin_names(self):
        shutil.copy(self.plugins / "hello.jar", self.plugins / "Hello Plugin-1.2.jar")
        shutil.copy(self.plugins / "hello.jar", self.plugins / "Hello_Plugin-1_2.jar")
        response = self.load()
        self.assertTrue(response["ok"])
        self.assertEqual(sorted(result["name"] for result in response["results"]), ["Hello_Plugin-1_2", "hello"], "two files never share a name")

    def test_all_non_command_events_decode_and_reach_plugin(self):
        self.load()
        events = [{"event": "tick", "tick": 123}, {"event": "player_join", "uuid": "00000000-0000-0000-0000-000000000001", "name": "teighto"}, {"event": "player_quit", "uuid": "00000000-0000-0000-0000-000000000001", "name": "teighto"}]
        for index, event in enumerate(events):
            response = self.host.request(id=index + 2, op="event", plugin="hello", event=event)
            self.assertTrue(response["ok"])
            self.assertTrue(response["results"][0]["enabled"])
            self.assertEqual(response["results"][0]["actions"], [])

    def test_plugin_actions_and_cancellable_events_use_the_shared_wire_format(self):
        self.add_fixture("action", class_name="ActionPlugin")
        loaded = next(entry for entry in self.load()["results"] if entry["name"] == "action")
        self.assertTrue(loaded["enabled"], loaded)
        self.assertEqual(sorted(loaded["actions"][0].pop("events")), ["block_break", "block_interact", "player_chat", "player_death"])
        self.assertEqual(loaded["actions"], [{"action": "subscribe"}, {"action": "schedule", "id": "start", "delay": 20}, {"action": "register_command", "name": "block", "description": "Block probe", "permission": None}])
        player = {"uuid": "00000000-0000-0000-0000-000000000001", "name": "teighto"}
        block = {**player, "dimension": "minecraft:overworld", "x": -1, "y": -64, "z": 30000000}
        send = lambda number, event: self.host.request(id=number, op="event", plugin="action", event=event)["results"][0]
        self.assertEqual(send(2, {"event": "player_chat", **player, "message": "hi"})["actions"], [{"action": "cancel"}, {"action": "send_message", "player": player["uuid"], "message": "teighto: hi"}])
        self.assertEqual(send(3, {"event": "block_break", **block})["actions"], [{"action": "cancel"}, {"action": "broadcast", "message": "minecraft:overworld -1 -64 30000000"}])
        for number, item in enumerate(({"item": "minecraft:stone"}, {"item": None}, {}), 4):
            expected = "item " + (item.get("item") or "null")
            self.assertEqual(send(number, {"event": "block_interact", **block, **item})["actions"], [{"action": "broadcast", "message": expected}])
        self.assertEqual(send(7, {"event": "player_death", **player})["actions"], [{"action": "broadcast", "message": "teighto died"}])
        self.assertEqual(send(8, {"event": "timer", "id": "start"})["actions"], [{"action": "cancel_task", "id": "start"}, {"action": "log", "level": "info", "message": "timer start"}])
        command = lambda name: {"event": "command", "sender": "teighto", "sender_kind": "player", "command": name, "args": []}
        self.assertEqual(send(9, command("all"))["actions"], [
            {"action": "kick", "player": player["uuid"], "reason": "bye"},
            {"action": "teleport", "player": player["uuid"], "x": 1.5, "y": 64.0, "z": -2.5},
            {"action": "teleport", "player": player["uuid"], "dimension": "minecraft:the_nether", "x": 0.0, "y": 70.0, "z": 0.0},
            {"action": "give_item", "player": player["uuid"], "item": "minecraft:bread", "count": 3},
            {"action": "set_block", "dimension": "minecraft:overworld", "x": 1, "y": 64, "z": 2, "block": "minecraft:oak_log[axis=x]"},
            {"action": "run_command", "command": "time set day"},
            {"action": "schedule", "id": "again", "delay": 5, "repeat": 10},
        ])

    def test_block_query_sends_the_position_and_returns_the_state(self):
        self.add_fixture("action", class_name="ActionPlugin")
        self.assertTrue(self.host.request(id=1, op="hello", min_protocol=2, max_protocol=2)["ok"])
        self.host.request(id=2, op="load", directory=str(self.plugins), server_version="0.0.1")
        calls = []
        def respond(call):
            calls.append(call["operation"])
            return self.native_result(call, {"block": "minecraft:oak_log[axis=x]"})
        event = {"event": "command", "sender": "teighto", "sender_kind": "player", "command": "block", "args": []}
        result = self.host.request(native=respond, id=3, op="event", plugin="action", event=event)
        self.assertEqual(calls, [{"query": "block", "dimension": "minecraft:overworld", "x": 1, "y": 64, "z": 2}])
        self.assertEqual(result["results"][0]["actions"], [{"action": "reply", "message": "minecraft:oak_log[axis=x]"}])

    def test_actions_outside_their_event_disable_the_plugin(self):
        names = ("cancel", "subscribe", "badtimer")
        for name in names:
            self.add_fixture(name, class_name="ActionPlugin")
        self.load()
        for number, name in enumerate(names, 2):
            result = self.host.request(id=number, op="event", plugin=name, event={"event": "command", "sender": "teighto", "sender_kind": "player", "command": name, "args": []})["results"][0]
            self.assertFalse(result["enabled"], name)
            self.assertEqual(result["actions"], [])

    def test_player_named_console_is_not_a_console_sender(self):
        self.add_fixture("sender", class_name="SenderPlugin")
        self.load()
        response = self.host.request(id=2, op="event", plugin="sender", event={"event": "command", "sender": "CONSOLE", "sender_kind": "player", "command": "who", "args": []})
        self.assertEqual(response["results"][0]["actions"], [{"action": "reply", "message": "PLAYER"}])
        missing = self.host.request(id=3, op="event", plugin="sender", event={"event": "command", "sender": "CONSOLE", "command": "who", "args": []})
        self.assertFalse(missing["ok"])

    def test_trusted_operator_flag_is_accepted_without_name_based_inference(self):
        self.add_fixture("sender", class_name="SenderPlugin")
        self.load()
        response = self.host.request(id=2, op="event", plugin="sender", event={"event": "command", "sender": "CONSOLE", "sender_kind": "player", "operator": False, "command": "who", "args": []})
        self.assertTrue(response["ok"], response)
        invalid = self.host.request(id=3, op="event", plugin="sender", event={"event": "command", "sender": "name", "sender_kind": "player", "operator": "true", "command": "who", "args": []})
        self.assertFalse(invalid["ok"])

    # Bukkit plugins: the server sends one event for all of them and gets their changes back.
    PLAYER_STATE = {"health": 20, "max_health": 20, "absorption": 0, "food": 20, "saturation": 5, "exhaustion": 0, "air": 300, "fire": 0, "gamemode": "survival", "level": 0, "exp": 0, "total_exp": 0, "flying": False, "allow_flight": False, "fly_speed": 0.05, "walk_speed": 0.1, "sneaking": False, "sprinting": False, "on_ground": True, "address": "127.0.0.1", "port": 4000, "ping": 5, "locale": "en_us", "view_distance": 8, "main_hand": "right", "effects": []}
    SERVER_INFO = {"max_players": 20, "port": 25565, "ip": "", "view_distance": 8, "simulation_distance": 8, "online_mode": False, "whitelist": False, "allow_flight": False, "hardcore": False, "generate_structures": True, "spawn_protection": 0, "default_gamemode": "survival", "motd": "A server", "tps": [20, 20, 20], "mspt": 1.5, "operators": [], "whitelisted": [], "banned": [], "banned_addresses": []}

    def paper_ready(self, **jars):
        self.host.close()
        self.host = Host(paper=True)
        self.addCleanup(self.host.close)
        self.online = []
        for name, source in jars.items():
            shutil.copy(ROOT / f"target/paper-bridge/{source}.jar", self.plugins / f"{name}.jar")
        self.assertTrue(self.host.request(id=1, op="hello", min_protocol=2, max_protocol=2)["ok"])
        return self.host.request(native=self.paper_answer, id=2, op="load", directory=str(self.plugins), server_version="0.0.1")

    def paper_answer(self, call):
        self.assertEqual(call["kind"], "paper_call")
        values = {"online_players": {"players": self.online}, "worlds": {"worlds": [self.world_snapshot()]}, "player_state": {"state": self.PLAYER_STATE},
                  "server_info": self.SERVER_INFO, "block_facts": {"blocks": []}, "item_facts": {"items": {}}, "inventory": {"items": [None] * 41, "held": 0}}
        answer = {"kind": "paper_result", "parent_id": call["parent_id"], "call_id": call["call_id"]}
        name = call["query"]["query"]
        answer.update({"value": values[name]} if name in values else {"error": f"unknown query {name}"})
        return answer

    def paper(self, identifier, **event):
        response = self.host.request(native=self.paper_answer, id=identifier, op="paper", event=event)
        self.assertTrue(response["ok"], response)
        return response["effects"]

    def test_paper_plugin_uses_real_api_through_host_json(self):
        loaded = self.paper_ready(paper="paper-probe")
        paper = next(result for result in loaded["results"] if result["name"] == "paper")
        self.assertTrue(paper["enabled"], paper)
        self.assertEqual(paper["title"], "PaperProbe")
        names = {effect["name"] for effect in loaded["effects"] if effect["action"] == "register_command"}
        self.assertLessEqual({"probe", "p", "paperprobe:probe", "paperprobe:p"}, names)
        self.assertIn({"action": "subscribe", "events": ["player_chat", "block_break"]}, loaded["effects"])
        for tick in (1, 2, 3):
            self.paper(10 + tick, event="tick", tick=tick)
        self.assertEqual(self.paper(20, event="command", line="p"), [{"action": "reply", "text": "hello:2:1:CONSOLE:p"}])
        guest = self.player_snapshot()
        self.online = [guest]
        self.paper(21, event="player_join", player=guest)
        denied = json.dumps(self.paper(22, event="command", line="p", player=guest))
        self.assertIn("you do not have permission", denied)
        self.assertNotIn("hello:", denied)
        at = {"dimension": "minecraft:overworld", "y": 64, "z": 0}
        self.assertIn({"action": "cancel"}, self.paper(23, event="block_break", player=guest, x=0, **at))
        self.assertNotIn({"action": "cancel"}, self.paper(24, event="block_break", player=guest, x=1, **at))
        self.online = []
        self.paper(25, event="player_quit", player=guest)
        shutdown = self.host.request(native=self.paper_answer, id=26, op="shutdown")
        self.assertTrue(all(not result["enabled"] for result in shutdown["results"]))
        self.assertEqual(self.host.process.wait(timeout=10), 0)

    def test_an_event_the_bridge_cannot_read_does_not_stop_plugins(self):
        self.paper_ready(paper="paper-probe")
        self.assertEqual(self.paper(3, event="nonsense"), [])
        self.assertEqual(self.paper(4, event="command", line="probe event"), [{"action": "reply", "text": "lowmonitor:true"}])

    def test_an_answer_to_another_question_stops_the_host(self):
        self.paper_ready(paper="paper-probe")
        def respond(call): return {**self.paper_answer(call), "call_id": call["call_id"] + 1}
        with self.assertRaises(AssertionError):
            self.host.request(native=respond, id=3, op="paper", event={"event": "player_join", "player": self.player_snapshot()})
        self.assertNotEqual(self.host.process.wait(timeout=10), 0)

    def test_paper_hard_dependencies_load_before_dependents(self):
        results = self.paper_ready(**{"z-base": "base-probe", "a-dependent": "dependent-probe"})["results"]
        self.assertTrue(all(result["enabled"] for result in results), results)
        self.assertEqual(len(results), 3)

    def test_custom_api_permissions_are_enforced_in_host(self):
        self.add_fixture("restricted", class_name="RestrictedPlugin")
        self.load()
        event = {"event": "command", "sender": "CONSOLE", "sender_kind": "player", "operator": False, "command": "private", "args": []}
        denied = self.host.request(id=2, op="event", plugin="restricted", event=event)
        self.assertEqual(denied["results"][0]["actions"], [{"action": "reply", "message": "Permission denied"}])
        event["operator"] = True
        allowed = self.host.request(id=3, op="event", plugin="restricted", event=event)
        self.assertEqual(allowed["results"][0]["actions"], [{"action": "reply", "message": "allowed:true"}])

    def test_paper_enable_failure_does_not_break_other_plugins(self):
        results = {item["name"]: item for item in self.paper_ready(broken="failing-probe", paper="paper-probe")["results"]}
        self.assertFalse(results["broken"]["enabled"])
        self.assertIn("intentional enable failure", results["broken"]["error"])
        self.assertTrue(results["paper"]["enabled"] and results["hello"]["enabled"])
        self.assertEqual(self.paper(3, event="command", line="probe event"), [{"action": "reply", "text": "lowmonitor:true"}])


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--java", required=True)
    parser.add_argument("--fixtures", required=True)
    args, remaining = parser.parse_known_args()
    JAVA = args.java
    FIXTURES = Path(args.fixtures)
    unittest.main(argv=[__file__, *remaining])
