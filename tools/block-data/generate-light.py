import argparse
import os
from pathlib import Path
import subprocess
import tempfile
from generate import ROOT, BUNDLE_SHA1, SERVER_SHA256, checked_hash


def main():
    parser = argparse.ArgumentParser(description="Export Minecraft 26.3 light emission and opacity per block state")
    parser.add_argument("--data", type=Path, default=ROOT / ".cache/vanilla/26.3")
    parser.add_argument("--java", default="java")
    parser.add_argument("--javac", default="javac")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = args.data.resolve()
    server = data / "versions/26.3/server-26.3.jar"
    checked_hash(data / "server.jar", "sha1", BUNDLE_SHA1)
    checked_hash(server, "sha256", SERVER_SHA256)
    with tempfile.TemporaryDirectory(prefix="zerqon-light-") as temporary:
        stage = Path(temporary)
        classpath = os.pathsep.join(map(str, [stage, server, *sorted((data / "libraries").rglob("*.jar"))]))
        subprocess.run([args.javac, "--release", "25", "-cp", classpath, "-d", temporary, str(Path(__file__).with_name("LightFacts.java"))], check=True)
        subprocess.run([args.java, "-cp", classpath, "LightFacts", str(stage / "light.bin"), str(stage / "faces.bin")], check=True)
        result = (stage / "light.bin").read_bytes()
        faces = (stage / "faces.bin").read_bytes()
    if len(result) != 35723:
        raise ValueError("Unexpected block state count")
    if not faces or len(faces) != 1 + len(result) + faces[0] ** 2 or max(faces[1:1+len(result)]) >= faces[0]:
        raise ValueError("Invalid light occlusion table")
    for name, payload in [('light', result), ('light-faces', faces)]:
        target = ROOT / f"crates/zerqon-blocks/assets/{name}-26.3.bin"
        if args.check:
            if target.read_bytes() != payload:
                raise ValueError(f"{target.name} differs from the official server")
        else:
            target.write_bytes(payload)
    print(f"Exported light data for {len(result)} states and {faces[0]} face profiles")


if __name__ == "__main__":
    main()
