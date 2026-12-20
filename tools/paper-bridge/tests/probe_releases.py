"""Run checksummed public releases on a local Java host, without a game server.

These are trusted executables. Use a disposable environment. Each command
result is recorded separately from enablement. No command is a pass by default.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[3]
CACHE = ROOT / "target/validation/plugins"
RELEASES = json.loads(Path(__file__).with_name("releases.lock.json").read_text(encoding="utf-8"))
GROUPS = (
    {"luckperms": "lp listgroups"},
    {"placeholderapi": "papi list", "deluxemenus": "dm list"},
    {"worldedit": "worldedit version", "worldguard": "worldguard version"},
    {"essentialsx": "list"},
    {"tab-was-taken": "tab list"},
    {"viaversion": "viaversion list", "viabackwards": "viabackwards help"},
)


def verified_jar(name, fetch):
    release = RELEASES[name]
    jar = CACHE / (name + ".jar")
    if not jar.exists() and fetch:
        url = release["url"]
        if not url.startswith("https://cdn.modrinth.com/data/"):
            raise ValueError(f"{name} has an unexpected source")
        req = urllib.request.Request(url, headers={"User-Agent": "teighto/Zerqon-Core 0.0.1 Java compatibility probe"})
        with urllib.request.urlopen(req, timeout=60) as response:
            data = response.read(16 * 1024**2 + 1)
        if hashlib.sha512(data).hexdigest() != release["sha512"]:
            raise ValueError(f"{name} hash mismatch")
        with jar.open("xb") as output:
            output.write(data)
    if jar.is_symlink() or jar.stat().st_size > 16 * 1024**2 or hashlib.sha512(jar.read_bytes()).hexdigest() != release["sha512"]:
        raise ValueError(f"Unverified JAR for {name}")
    return jar


def probe(group, flags, java):
    with tempfile.TemporaryDirectory(prefix="run-", dir=CACHE) as work:
        root = Path(work)
        directory = root / "plugins/java-plugins"
        directory.mkdir(parents=True)
        for name in group:
            shutil.copyfile(verified_jar(name, False), directory / (name + ".jar"))
        reqs = [
            dict(op="hello", min_protocol=2, max_protocol=2),
            dict(op="load", directory=str(directory), server_version="0.0.1"),
            dict(op="list"),
            dict(op="event", event={"event": "tick", "tick": 1}),
        ]
        for name, line in group.items():
            label, *args = line.split()
            reqs.append(dict(op="event", plugin=name, event={"event": "command", "sender": "CONSOLE",
                        "sender_kind": "console", "operator": True, "command": label, "args": args}))
        reqs.append(dict(op="shutdown"))
        rows, stderr = run_host(java, root, flags, reqs)
        if sorted(r["name"] for r in rows[1]["results"]) != sorted(group):
            raise RuntimeError("Host omitted a requested plugin")
        for plugin in rows[1]["results"]:
            print(plugin["name"], "enabled" if plugin["enabled"] else plugin.get("error", "disabled"))
        for cmd, reply in zip(group.values(), rows[4:-1]):
            print("  /" + cmd, json.dumps(reply, ensure_ascii=False)[:450])
        return {"commands": group, "responses": rows,
                "stderr": stderr}


def run_host(java, root, flags, reqs):
    env = {k: v for k, v in os.environ.items() if k.upper() in ("SYSTEMROOT", "WINDIR", "LANG", "LC_ALL")}
    work = str(root)
    env.update({k: work for k in ("TMP", "TEMP", "HOME", "USERPROFILE")})
    libs = ROOT / "libraries"
    cp = [libs / "zerqon-java-host-0.0.1.jar", *sorted((libs / "paper").glob("*.jar")), libs / "gson-2.13.2.jar"]
    cmd = [java, "-Xms16M", "-Xmx384M", "-Duser.home=" + work, "-Djava.io.tmpdir=" + work,
           "-Dhttp.proxyHost=127.0.0.1", "-Dhttp.proxyPort=1", "-Dhttps.proxyHost=127.0.0.1",
           "-Dhttps.proxyPort=1", "-DsocksProxyHost=127.0.0.1", "-DsocksProxyPort=1",
           *flags, "-cp", os.pathsep.join(map(str, cp)), "io.github.teighto.zerqon.host.PluginHost"]
    wire = "".join(json.dumps(dict(id=i, **r)) + "\n" for i, r in enumerate(reqs, 1))
    proc = subprocess.run(cmd, input=wire.encode(), capture_output=True, timeout=45, cwd=root, env=env)
    rows = [json.loads(line) for line in proc.stdout.splitlines()]
    if proc.returncode or [r.get("id") for r in rows] != list(range(1, len(reqs) + 1)):
        raise RuntimeError(f"Invalid host protocol or termination for {root.name}: " +
                           proc.stderr.decode("utf-8", "replace")[-1400:])
    if not all(rows[i]["ok"] for i in [0, 1, 2, -1]):
        raise RuntimeError(f"Host could not process probe: {rows}")
    return rows, proc.stderr.decode("utf-8", "replace")[-16000:]


PAPER = "paper-api-1.21.11-R0.1-20261212.192922-92.jar"
PAPER_URL = "https://repo.papermc.io/repository/maven-public/io/papermc/paper/paper-api/1.21.11-R0.1-SNAPSHOT/"
PAPER_HASH = "c577b181c11a8674310e56c92a91e31c010b7f04c9bd10b91c3be18374401070"


def verify_control(java, fetch):
    """Compile the existing PaperProbe with Paper 1.21.11, then use the installed host."""
    jar = CACHE / PAPER
    if not jar.exists() and fetch:
        with urllib.request.urlopen(PAPER_URL + PAPER, timeout=60) as response:
            data = response.read(16 * 1024**2 + 1)
        if hashlib.sha256(data).hexdigest() != PAPER_HASH:
            raise ValueError("Paper API digest mismatch")
        with jar.open("xb") as output:
            output.write(data)
    if jar.is_symlink() or hashlib.sha256(jar.read_bytes()).hexdigest() != PAPER_HASH:
        raise ValueError("Unverified Paper API")
    with tempfile.TemporaryDirectory(prefix="paper-", dir=CACHE) as work:
        root = Path(work)
        classes = root / "classes"
        classes.mkdir()
        libraries = ROOT / "libraries"
        dependencies = sorted((libraries / "paper").glob("*.jar"))
        cp = [jar, *(p for p in dependencies if not p.name.startswith(("paper-api-", "zerqon-")))]
        source = Path(__file__).resolve().parent / "fixtures/io/github/teighto/zerqon/fixtures/PaperProbe.java"
        subprocess.run(["javac", "--release", "21", "-encoding", "UTF-8", "-Xlint:all", "-Werror",
                        "-cp", os.pathsep.join(map(str, cp)), "-d", classes, source], check=True, timeout=30)
        directory = root / "plugins/java-plugins"
        directory.mkdir(parents=True)
        for key, api in [("control", "1.21.11"), ("future", "26.4"), ("legacy", "1.12"), ("early", "1.13"),
                         ("otherpatch", "1.21.4"), ("missing", None)]:
            with zipfile.ZipFile(directory / (key + ".jar"), "x") as archive:
                metadata = f"name: {key}\nversion: 1.0\nmain: io.github.teighto.zerqon.fixtures.PaperProbe\n"
                if api:
                    metadata += f"api-version: '{api}'\n"
                metadata += "commands:\n  probe:\n    aliases: [p]\n    permission: zerqon.probe\npermissions:\n  zerqon.probe:\n    default: op\n"
                archive.writestr("plugin.yml", metadata)
                archive.writestr("config.yml", "greeting: hello\n")
                for path in classes.rglob("*.class"):
                    archive.write(path, path.relative_to(classes).as_posix())
        reqs = [
            dict(op="hello", min_protocol=2, max_protocol=2),
            dict(op="load", directory=str(directory), server_version="0.0.1"),
            *(dict(op="event", event={"event": "tick", "tick": t}) for t in (1, 2, 3)),
            *(dict(op="event", plugin="control", event={"event": "command", "sender": "CONSOLE",
                   "sender_kind": "console", "operator": True, "command": command, "args": args})
              for command, args in [("p", []), ("probe", ["event"])]),
            dict(op="shutdown"),
        ]
        for flags in [[], ["-Dzerqon.paper.experimental-1-21=true"]]:
            rows, _ = run_host(java, root, flags, reqs)
            enabled = [r["name"] for r in rows[1]["results"] if r["enabled"]]
            if enabled != (["control"] if flags else []) or len(rows[1]["results"]) != 6:
                raise RuntimeError(f"Incorrect API gate: {rows[1]}")
            for result in rows[1]["results"]:
                if not result["enabled"] and "api-version" not in result.get("error", ""):
                    raise RuntimeError(f"Gate failed to reject unsupported declaration: {result}")
            if flags:
                if not all(r["ok"] for r in rows):
                    raise RuntimeError(f"Command/host protocol failure: {rows}")
                for r, text in zip(rows[5:7], ["hello:2:1:CONSOLE:p", "lowmonitor:true"]):
                    if r["results"][0]["actions"] != [{"action": "reply", "message": text}]:
                        raise RuntimeError(f"Unexpected command behavior: {r}")
                saved = (root / "config/control/config.yml").read_text(encoding="utf-8")
                if "enabled: true" not in saved or rows[-1]["results"] != [{"name":"control","enabled":False,"actions":[]}]:
                    raise RuntimeError("Plugin configuration or shutdown failed")
    print("Paper 1.21.11 control passed: API gate, YAML, ticks, alias, event cancellation, shutdown")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fetch", action="store_true", help="Download missing pinned releases from Modrinth or PaperMC")
    parser.add_argument("--experimental", action="store_true", help="Test opt-in Paper 1.21.11 API declarations")
    parser.add_argument("--control", action="store_true", help="Verify a plugin built against Paper 1.21.11")
    args = parser.parse_args()
    java = shutil.which("java")
    if not java:
        raise SystemExit("java not found")
    CACHE.mkdir(parents=True, exist_ok=True)
    if args.control:
        verify_control(java, args.fetch)
        return
    for name in RELEASES:
        verified_jar(name, args.fetch)
    flags = ["-Dzerqon.paper.experimental-1-21=true"] if args.experimental else []
    report = [probe(group, flags, java) for group in GROUPS]
    path = CACHE / ("experimental.json" if args.experimental else "default.json")
    path.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print("Probe completed. Inspect individual plugin outcomes in", path)


if __name__ == "__main__":
    main()
