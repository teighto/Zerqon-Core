"""Exercise an unmodified PlaceholderAPI release and a dependent plugin on a loopback Zerqon."""

import argparse
import asyncio
import hashlib
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

from probe_releases import CACHE, PAPER, RELEASES, ROOT, run_host, verified_jar, verify_control


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def consumer(root, papi):
    classes = root / "classes"
    classes.mkdir()
    common = [p for p in (ROOT / "libraries/paper").glob("*.jar")
              if not p.name.startswith(("paper-api-", "zerqon-"))]
    cp = os.pathsep.join(map(str, [CACHE / PAPER, papi, *common]))
    subprocess.run(["javac", "--release", "21", "-Xlint:all", "-Werror", "-encoding", "UTF-8",
                    "-cp", cp, "-d", classes, Path(__file__).with_name("PlaceholderConsumer.java")],
                   check=True, timeout=30)
    with zipfile.ZipFile(root / "plugins/java-plugins/consumer.jar", "x") as archive:
        archive.writestr("plugin.yml", "name: Consumer\nmain: io.github.teighto.zerqon.fixtures.PlaceholderConsumer\n"
                         "version: '1'\napi-version: '1.21.11'\ndepend: [PlaceholderAPI]\ncommands:\n  consume: {}\n")
        for path in sorted(classes.rglob("*.class")):
            archive.write(path, path.relative_to(classes).as_posix())


def negative_checks(java, root, directory, permission):
    declarations = root / "config/paper-compatibility"
    for flags, record in [
        ([], permission),
        (["-Dzerqon.paper.experimental-1-21=true"], "1.13 " + "0" * 128),
        (["-Dzerqon.paper.experimental-1-21=true"], "1.13 not-a-checksum"),
    ]:
        declarations.write_text(record + "\n", encoding="ascii")
        rows, _ = run_host(java, root, flags, [
            dict(op="hello", min_protocol=2, max_protocol=2),
            dict(op="load", directory=str(directory), server_version="0.0.1"),
            dict(op="list"), dict(op="shutdown"),
        ])
        result, = rows[1]["results"]
        require(not result["enabled"] and not rows[2]["results"] and not rows[3]["results"],
                f"Unexpected enablement for blocked legacy artifact: {rows}")
        require("api-version" in result["error"] or "paper-compatibility" in result["error"],
                f"Unexpected rejection reason: {rows}")
    declarations.write_text(permission + "\n", encoding="ascii")


async def exercise(binary, data, root, java):
    spec = importlib.util.spec_from_file_location("wire", ROOT / "scripts/load-test.py")
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    shutil.copytree(ROOT / "libraries", root / "libraries")
    (root / "eula.txt").write_text("eula=true\n", encoding="ascii")
    (root / "server.properties").write_text(
        "server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nlevel-type=flat\nlevel-seed=42\nview-distance=1\n",
        encoding="ascii")
    (root / "server.settings").write_text(
        "paper_1_21_11_preview=true\njava_plugins=true\nspawn_mobs=false\nupdate_check=false\n"
        f"auto_download_runtime=false\njava_executable='{Path(java).as_posix()}'\n", encoding="utf-8")
    # Keep the same network restrictions as probe_releases.py for every child JVM.
    env = {k: v for k, v in os.environ.items() if k.upper() in ("SYSTEMROOT", "WINDIR", "LANG", "LC_ALL")}
    env.update({k: str(root) for k in ("TMP", "TEMP", "HOME", "USERPROFILE")})
    env["JAVA_TOOL_OPTIONS"] = (f'-Duser.home="{root}" -Djava.io.tmpdir="{root}" '
                                '-Dhttp.proxyHost=127.0.0.1 -Dhttp.proxyPort=1 '
                                '-Dhttps.proxyHost=127.0.0.1 -Dhttps.proxyPort=1 '
                                '-DsocksProxyHost=127.0.0.1 -DsocksProxyPort=1')
    process = await asyncio.create_subprocess_exec(
        binary, "--directory", root, "--data", data, "--no-color", cwd=root, env=env,
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
    lines = []
    client = None

    async def expect(marker, command=None):
        if command:
            process.stdin.write((command + "\n").encode())
            await process.stdin.drain()
        async with asyncio.timeout(45 if not command else 8):
            while raw := await process.stdout.readline():
                line = raw.decode("utf-8", "replace").rstrip()
                lines.append(line)
                if marker in line:
                    return line.split(marker, 1)[1]
        raise RuntimeError(f"Server stopped before {marker!r}")

    try:
        port = int(await expect("Listening on 127.0.0.1:"))
        await expect("2.12.3", "papi version")
        await expect("zerqon", "papi list")
        await expect("before=0", "papi parse --null before=%zerqon_online%")
        args = wire.parse_args(["--port", str(port), "--clients", "1", "--scenario", "idle"])
        client = wire.Client(args, 0, {"names": {"ZLoad263_00"}})
        await client.join()
        require(client.joined and client.chunks == 9, f"Play connection failed: {client.failure}")
        await expect("connected=1", "papi parse --null connected=%zerqon_online%")
        await expect("Zerqon/1/%zerqon_unknown%", "consume %zerqon_server%/%zerqon_online%/%zerqon_unknown%")
        await client.close()
        await expect("Player left player=ZLoad263_00")
        await expect("after=0", "papi parse --null after=%zerqon_online%")
    finally:
        if client and not client.closed:
            await client.close()
        if process.returncode is None:
            process.stdin.write(b"stop\n")
            try:
                rest, _ = await asyncio.wait_for(process.communicate(), timeout=30)
                lines.extend(rest.decode("utf-8", "replace").splitlines())
            except asyncio.TimeoutError:
                process.kill()
                await process.wait()
                raise
        (CACHE / "placeholder-live.log").write_text("\n".join(lines), encoding="utf-8")
    require(process.returncode == 0 and any("Stopped cleanly" in line for line in lines), "Server cleanup failed")
    print("PlaceholderAPI passed: version, list, parse, consumer, 0->1->0 online, shutdown")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fetch", action="store_true", help="Fetch missing checksummed fixtures")
    parser.add_argument("--server", type=Path, default=ROOT / "target/release" /
                        ("zerqon.exe" if os.name == "nt" else "zerqon"))
    parser.add_argument("--data", type=Path, default=ROOT / ".cache/vanilla/26.3")
    args = parser.parse_args()
    java = shutil.which("java")
    require(java, "Java 25 required")
    CACHE.mkdir(parents=True, exist_ok=True)
    verify_control(java, args.fetch)
    release = verified_jar("placeholderapi", args.fetch)
    with tempfile.TemporaryDirectory(prefix="placeholder-", dir=CACHE) as d:
        root = Path(d)
        directory = root / "plugins/java-plugins"
        directory.mkdir(parents=True)
        papi = directory / "placeholderapi.jar"
        shutil.copyfile(release, papi)
        config = root / "config/PlaceholderAPI"
        config.mkdir(parents=True)
        (config / "config.yml").write_text("check_updates: false\ncloud_enabled: false\n", encoding="ascii")
        for parent in ("config", "plugins"):
            metrics = root / parent / "bStats"
            metrics.mkdir()
            (metrics / "config.yml").write_text("enabled: false\n", encoding="ascii")
        digest = hashlib.sha512(papi.read_bytes()).hexdigest()
        require(digest == RELEASES["placeholderapi"]["sha512"], "Copied release hash mismatch")
        negative_checks(java, root, directory, "1.13 " + digest)
        consumer(root, papi)
        asyncio.run(exercise(args.server.resolve(strict=True), args.data.resolve(strict=True), root, java))


if __name__ == "__main__":
    main()
