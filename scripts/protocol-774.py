"""Prepare full registry data, run a loopback ViaProxy, or test a disposable server."""

import argparse
from contextlib import contextmanager
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = "3.5.1"
JAR = f"ViaProxy-{VERSION}.jar"
URL = f"https://github.com/ViaVersion/ViaProxy/releases/download/v{VERSION}/{JAR}"
SHA256 = "d2e5a69bea90e3b5d9e1c8be182070f9af22b008d1ba2ddae998bd3961be660c"
HOST = "127.0.0.1"
USER = "Anvil774"
COUNT = 100


def verify_jar(path):
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != SHA256:
            raise ValueError(f"{path} does not match the pinned ViaProxy SHA-256")


def registry_classpath(root, data):
    # Only use libraries listed by the verified 26.3 distribution.
    bundle = root / "server.jar"
    data.reject_links(bundle)
    if not data.verified_file(bundle, data.SERVER_SHA1):
        raise ValueError("Run python scripts/prepare-data.py to prepare the official server bundle")
    jars = []
    with zipfile.ZipFile(bundle) as archive:
        for folder in ("versions", "libraries"):
            manifest = archive.read(f"META-INF/{folder}.list").decode("utf-8")
            for line in manifest.splitlines():
                digest, _, relative = line.split("\t")
                path = root.joinpath(folder, *data.safe_archive_path(relative))
                data.reject_links(path)
                with path.open("rb") as stream:
                    if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
                        raise ValueError(f"Cached JAR failed its checksum: {path.name}")
                jars.append(str(path))
    return jars


def prepare(args):
    spec = importlib.util.spec_from_file_location("prepare_data", ROOT / "scripts/prepare-data.py")
    data = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(data)
    args.cache.mkdir(parents=True, exist_ok=True)
    proxy = args.cache / JAR
    if not proxy.exists():
        with tempfile.TemporaryDirectory(dir=args.cache) as temp:
            candidate = Path(temp) / JAR
            with urllib.request.urlopen(URL, timeout=90) as response, candidate.open("wb") as target:
                shutil.copyfileobj(response, target)
            verify_jar(candidate)
            candidate.replace(proxy)
    verify_jar(proxy)
    data.reject_links(args.data)
    with data.prepare_lock(args.data), tempfile.TemporaryDirectory(dir=args.data) as temp:
        source = args.data / "registries-sync.json"
        target = args.data / "registries-network.json"
        data.reject_links(source)
        data.reject_links(target)
        candidate = Path(temp) / target.name
        classpath = os.pathsep.join([temp, *registry_classpath(args.data, data)])
        subprocess.run([args.javac, "-encoding", "UTF-8", "--release", "25", "-cp", classpath,
                        "-d", temp, ROOT / "tools/registry-data/NetworkRegistries.java"],
                       check=True, timeout=90, cwd=temp)
        subprocess.run([args.java, "-Xmx768M", "-cp", classpath, "NetworkRegistries", source, candidate],
                       check=True, timeout=120, cwd=temp)
        result = json.loads(candidate.read_text(encoding="utf-8"))
        original = json.loads(source.read_text(encoding="utf-8"))
        expected = {r["name"]: {e["id"] for e in r["entries"]} for r in original["registries"]}
        actual = {name: set(entries) for name, entries in result["registries"].items()}
        if result["version"] != "26.3" or result["protocol"] != 777 or actual != expected:
            raise ValueError("Network export does not match prepared game data")
        candidate.replace(target)
        print(f"Prepared {len(actual)} registries and {sum(map(len, actual.values()))} entries at {target}")


def java_executable(java):
    # Windows javapath can be a shim that leaves a child JVM running on termination.
    props = subprocess.check_output([java, "-XshowSettings:properties", "-version"],
                                    stderr=subprocess.STDOUT, text=True, timeout=10)
    home = next(line.split(" = ", 1)[1] for line in props.splitlines()
                if line.strip().startswith("java.home = "))
    return Path(home) / "bin" / ("java.exe" if os.name == "nt" else "java")


def proxy_command(args, port, backend):
    jar = args.cache / JAR
    verify_jar(jar)
    heap = 1024 if args.action == "load" and args.clients > 100 else 512
    # YAML parsing in the 3.5.1 CLI otherwise interprets 26.3 as a number.
    return [java_executable(args.java), f"-Xmx{heap}M", "-Djava.awt.headless=true",
            "-jar", jar, "cli", "--bind-address", f"{HOST}:{port}",
            "--backend-address", f"{HOST}:{backend}", "--backend-version", "'26.3'"]


def install_login_order(args, directory):
    if not args.ordered_login:
        return
    jar = args.cache / JAR
    if VERSION != "3.5.1":
        raise ValueError("The optional login ordering requires ViaProxy 3.5.1")
    verify_jar(jar)
    plugins = directory / "plugins"
    plugins.mkdir()
    with tempfile.TemporaryDirectory(dir=directory) as temp:
        subprocess.run([args.javac, "-encoding", "UTF-8", "--release", "17", "-cp", jar,
                        "-d", temp, ROOT / "tools/registry-data/LoginOrder.java"],
                       check=True, timeout=60, cwd=temp)
        name = "local/zerqon/LoginOrder.class"
        with zipfile.ZipFile(plugins / "login-order.jar", "x") as archive:
            archive.writestr("viaproxy.yml", "name: ZerqonLoginOrder\nauthor: Zerqon\nversion: '1'\n"
                             "main: local.zerqon.LoginOrder\nmin-version: '3.5.1'\n")
            archive.write(Path(temp) / name, name)


@contextmanager
def process(command, directory, log, *, server=False):
    log_filter = "info,zerqon::connection=debug,zerqon::server=debug" if server else "info"
    with log.open("wb") as stream:
        child = subprocess.Popen(command, cwd=directory, stdin=subprocess.PIPE, stdout=stream,
                                 stderr=subprocess.STDOUT, env={**os.environ, "RUST_LOG": log_filter})
        try:
            yield child
        finally:
            if child.poll() is None:
                if not server:
                    child.terminate()
                try:
                    child.communicate(b"stop\n" if server else None, timeout=20)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
                    raise
            child.stdin.close()
            if server and child.returncode != 0:
                raise RuntimeError(f"Zerqon exited with {child.returncode}, see {log}")


def wait_for(child, log, marker):
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        exited = child.poll() is not None
        for line in log.read_text(encoding="utf-8", errors="replace").splitlines():
            if marker in line:
                return line.partition(marker)[2].strip()
        if exited:
            break
        time.sleep(0.1)
    raise RuntimeError(f"Expected {marker!r}, see {log}")


def test(args):
    if not (args.data / "registries-network.json").is_file():
        raise ValueError("Run protocol-774.py prepare first")
    if not (args.cache / "node_modules/minecraft-protocol").is_dir():
        raise ValueError(f"Run npm install --prefix {args.cache} --ignore-scripts --save-exact minecraft-protocol@1.68.0")
    load = args.action == "load"
    directory = Path(tempfile.mkdtemp(prefix=f"{args.action}-", dir=args.cache))
    print(f"Disposable world and logs: {directory}", flush=True)
    proxy_dir = directory / "proxy"
    proxy_dir.mkdir()
    install_login_order(args, proxy_dir)
    (directory / "eula.txt").write_text("eula=true\n", encoding="utf-8")
    (directory / "server.properties").write_text(
        "server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nlevel-type=flat\nlevel-seed=42\n"
        "view-distance=1\ngamemode=survival\nnetwork-compression-threshold=256\n"
        f"max-players={args.clients if load else 20}\n", encoding="utf-8")
    if load:
        custom = f"connection_throttle_ms=0\nmax_connections={max(128, args.clients)}\n"
    else:
        custom = "".join(f'\n[[anvil.custom-enchantments]]\nid="test:e{i}"\n'
                         'supported-items=["minecraft:diamond_sword"]\n' for i in range(COUNT))
    (directory / "server.settings").write_text(
        "java_plugins=false\nupdate_check=false\nspawn_mobs=false\n" + custom, encoding="utf-8")
    for mode in (("load",) if load else ("anvil", "restart")):
        backend_log = directory / f"{mode}-server.log"
        proxy_log = directory / f"{mode}-proxy.log"
        client_log = directory / f"{mode}-client.log"
        backend = [args.server, "--directory", directory, "--data", args.data, "--no-color"]
        with process(backend, directory, backend_log, server=True) as server:
            port = int(wait_for(server, backend_log, f"Listening on {HOST}:"))
            with socket.socket() as sock:
                sock.bind((HOST, 0))
                frontend = sock.getsockname()[1]
            command = proxy_command(args, frontend, port)
            with process(command, proxy_dir, proxy_log) as proxy:
                if args.ordered_login:
                    wait_for(proxy, proxy_log, "Enabled plugin 'ZerqonLoginOrder'")
                wait_for(proxy, proxy_log, f"Binding proxy server to {HOST}:{frontend}")
                if load:
                    client = [args.node, "--max-old-space-size=1536", ROOT / "scripts/load-protocol-774.cjs",
                              args.cache, str(frontend), str(args.clients), str(args.seconds)]
                    with process(client, directory, client_log) as probe:
                        result = probe.wait(timeout=args.seconds * 2 + 60 + args.clients // 5)
                        print(client_log.read_text(encoding="utf-8"))
                        if result != 0:
                            raise RuntimeError(f"Protocol load check failed, see {client_log}")
                        report = json.loads((directory / "load.json").read_text(encoding="utf-8"))
                        if report["successful"] != args.clients or report["protocol"] != 774:
                            raise RuntimeError(f"Incomplete load result, see {client_log}")
                    continue
                client = [args.node, ROOT / "scripts/test-protocol-774.cjs", args.cache,
                          str(frontend), mode, USER, str(COUNT)]
                with process(client, directory, client_log) as probe:
                    wait_for(probe, client_log, "Received chunks")
                    edit = b"setblock -1 79 8 torch\n" if mode == "anvil" else b"fill -1 79 8 -1 79 8 air\n"
                    server.stdin.write(edit)
                    server.stdin.flush()
                    wait_for(probe, client_log, "Verified light")
                    if mode == "anvil":
                        entries = ",".join(f"test:e{i}=1" for i in range(COUNT))
                        commands = ["setblock 2 64 0 anvil", f"xp set {USER} 50 levels",
                                    f"give {USER} diamond_sword", f"givebook {USER} {entries}"]
                        server.stdin.write(("\n".join(commands) + "\n").encode())
                        server.stdin.flush()
                        wait_for(probe, client_log, "Insufficient XP rejected")
                        server.stdin.write(f"xp set {USER} 110 levels\n".encode())
                        server.stdin.flush()
                    if probe.wait(timeout=45) != 0 or "PASS " not in client_log.read_text(encoding="utf-8"):
                        raise RuntimeError(f"Protocol check failed, see {client_log}")
                    print(client_log.read_text(encoding="utf-8"))
                    wait_for(server, backend_log, f"Player left player={USER}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "proxy", "test", "load"))
    parser.add_argument("--clients", type=int, default=10)
    parser.add_argument("--seconds", type=int, default=12)
    parser.add_argument("--ordered-login", action="store_true",
                        help="Use the optional protocol 774 login-order plugin on ViaProxy 3.5.1")
    parser.add_argument("--data", type=Path, default=ROOT / ".cache/vanilla/26.3")
    parser.add_argument("--cache", type=Path, default=ROOT / ".cache/protocol-774")
    parser.add_argument("--java", default="java")
    parser.add_argument("--javac", default="javac")
    parser.add_argument("--node", default="node")
    parser.add_argument("--port", type=int, default=25568)
    parser.add_argument("--backend", type=int, default=25565)
    parser.add_argument("--server", type=Path, default=ROOT / "target/release" /
                        ("zerqon.exe" if os.name == "nt" else "zerqon"))
    args = parser.parse_args()
    args.cache, args.data, args.server = args.cache.resolve(), args.data.resolve(), args.server.resolve()
    if args.action == "prepare":
        if args.ordered_login:
            parser.error("--ordered-login applies to proxy, test or load")
        prepare(args)
    elif args.action in ("test", "load"):
        if not (1 <= args.clients <= 250 and 12 <= args.seconds <= 120):
            parser.error("Provide 1..250 clients and 12..120 seconds")
        test(args)
    else:
        if not (1 <= args.port <= 65535 and 1 <= args.backend <= 65535 and args.port != args.backend):
            parser.error("Provide two distinct ports in 1..65535")
        with tempfile.TemporaryDirectory(dir=args.cache) as temp:
            install_login_order(args, Path(temp))
            subprocess.run(proxy_command(args, args.port, args.backend), cwd=temp, check=True)


if __name__ == "__main__":
    main()
