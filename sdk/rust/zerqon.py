"""Create, build and install a Rust/WASM plugin for Zerqon."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib


SDK = Path(__file__).resolve().parent
ROOT = SDK.parents[1]
API = ROOT / "crates/zerqon-plugin-api"
TARGET = "wasm32-unknown-unknown"
MODULE_LIMIT = 4 * 1024 * 1024


def plugin_name(value):
    if not isinstance(value, str) or not re.fullmatch(r"[a-zA-Z0-9_-]{1,64}", value):
        raise ValueError("Имя плагина должно содержать от 1 до 64 латинских букв, цифр, _ или -")
    if re.fullmatch(r"con|prn|aux|nul|com[1-9]|lpt[1-9]", value, re.I):
        raise ValueError("Выбери другое имя. Это имя зарезервировано в Windows.")
    return value


def create(project, command):
    name = plugin_name(project.name)
    command = plugin_name(command if command is not None else name).lower()
    if os.path.lexists(project):
        raise ValueError(f"Путь уже занят. Выбери новую папку: {project}")
    if not (API / "Cargo.toml").is_file():
        raise ValueError("Нужны исходники Zerqon с папкой crates/zerqon-plugin-api")
    workspace = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]
    try:
        api_path = Path(os.path.relpath(API, project.resolve()))
    except ValueError:  # Different Windows drives.
        api_path = API
    manifest = f'''[package]
name = "zerqon-plugin-{name.lower()}"
version = "0.1.0"
edition = "{workspace['edition']}"
rust-version = "{workspace['rust-version']}"
publish = false

[package.metadata.zerqon]
name = "{name}"

[lib]
name = "plugin_{name.lower().replace('-', '_')}"
crate-type = ["cdylib"]

[dependencies]
zerqon-plugin-api = {{ path = {json.dumps(api_path.as_posix(), ensure_ascii=False)} }}

[profile.release]
opt-level = "s"
strip = true
panic = "abort"

[workspace]
'''
    template = (SDK / "lib.rs.in").read_text(encoding="utf-8")
    project.mkdir(parents=True, exist_ok=False)
    (project / "src").mkdir()
    for path, text in [("Cargo.toml", manifest), ("src/lib.rs", template.replace("@COMMAND@", command)),
                       (".gitignore", "/target/\n")]:
        with (project / path).open("x", encoding="utf-8", newline="\n") as out:
            out.write(text)
    print(f"Проект {project} создан. Команда /{command}. Код в {project / 'src/lib.rs'}")


def build(project):
    manifest = project / "Cargo.toml"
    config = tomllib.loads(manifest.read_text(encoding="utf-8"))
    name = plugin_name(config.get("package", {}).get("metadata", {}).get("zerqon", {}).get("name"))
    library = config.get("lib", {})
    target_name = library.get("name", "")
    if "cdylib" not in library.get("crate-type", []) or not re.fullmatch(r"[a-zA-Z_][a-zA-Z0-9_]*", target_name):
        raise ValueError("В Cargo.toml нужны имя библиотеки и crate-type = [\"cdylib\"]")
    output = project / "target"
    subprocess.run(["cargo", "build", "--release", "--lib", "--target", TARGET,
                    "--manifest-path", manifest, "--target-dir", output], cwd=project, check=True)
    artifact = output / TARGET / "release" / (target_name + ".wasm")
    with artifact.open("rb") as stream:
        data = stream.read(MODULE_LIMIT + 1)
    if len(data) > MODULE_LIMIT or not data.startswith(b"\0asm\x01\0\0\0"):
        raise ValueError("Нужен модуль WebAssembly версии 1 размером до 4 МиБ")
    print(f"Собрано: {artifact}")
    return name, data


def install(server, name, data, replace):
    directory = server / "plugins/rust-plugins"
    if not directory.is_dir():
        raise ValueError(f"Не найдена папка {directory}. Проверь --server и выполни --init в папке сервера.")
    target = directory / (name + ".wasm")
    if os.path.lexists(target):
        if target.is_symlink() or not target.is_file():
            raise ValueError(f"Путь занят ссылкой или каталогом: {target}")
        if not replace:
            raise ValueError(f"{target} уже существует. Для обновления своего плагина добавь --replace.")
    # Publish only complete modules. An exclusive link also protects against
    # another installer creating the destination during the copy.
    with tempfile.TemporaryDirectory(prefix=".zerqon-", dir=directory) as work:
        staged = Path(work) / "module"
        staged.write_bytes(data)
        if replace:
            os.replace(staged, target)
        else:
            os.link(staged, target)
    print(f"Установлено: {target}. Перезапусти сервер.")


def main():
    parser = argparse.ArgumentParser(description="Мини-SDK для Rust-плагинов Zerqon")
    commands = parser.add_subparsers(dest="action", required=True)
    new = commands.add_parser("new", aliases=["create"], help="Создать проект в новой папке")
    new.add_argument("project", type=Path)
    new.add_argument("--command", help="Игровая команда без /, по умолчанию имя проекта")
    for action, help_text in [("build", "Собрать WASM"), ("install", "Собрать и установить WASM")]:
        cmd = commands.add_parser(action, help=help_text)
        cmd.add_argument("project", nargs="?", type=Path, default=Path("."))
        if action == "install":
            cmd.add_argument("--server", required=True, type=Path, help="Папка сервера с plugins/")
            cmd.add_argument("--replace", action="store_true", help="Заменить установленный .wasm")
    args = parser.parse_args()
    try:
        if args.action in ("new", "create"):
            create(args.project, args.command)
        else:
            name, data = build(args.project.resolve(strict=True))
            if args.action == "install":
                install(args.server, name, data, args.replace)
    except subprocess.CalledProcessError as error:
        parser.exit(error.returncode, "Cargo не смог собрать плагин. Проверь ошибки выше.\n")
    except (OSError, ValueError) as error:
        parser.exit(1, f"Zerqon SDK: {error}\n")


if __name__ == "__main__":
    main()
