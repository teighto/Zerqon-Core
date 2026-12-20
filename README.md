# Zerqon

**Public beta · Minecraft Java 26.3 · Protocol 777 · Rust · Windows and Linux x86‑64**

[English](#english) · [Русский](#russian) · [Quick start / Запуск](docs/PUBLIC_BETA.md) · [PROXY v1/v2](docs/PROXY_PROTOCOL.md) · [Changelog](CHANGELOG.md)

<a id="english"></a>
## English

Zerqon is a Rust server for Minecraft Java Edition. The public beta focuses on Survival, world persistence, network performance and Java and WebAssembly plugins. Join with a regular **26.3** client. The [1.21.11 adapter](docs/PROTOCOL_774.md) is a separate loopback experiment.

**Use a fresh world and expect resets.** Redstone, fluids, mobs and crafting menus have gaps. Paper compatibility is experimental. Check the [gameplay matrix](IMPLEMENTATION_STATUS.md) and [plugin results](docs/PLUGIN_PROBES.md) before moving anything to the beta.

### Run a test server

Extract the ZIP for your platform. On Linux, run these commands from the extracted directory. In PowerShell, use `.\zerqon.exe` in place of `./zerqon` and skip `chmod`.

```sh
chmod +x zerqon
./zerqon --init-public-beta --directory beta
./zerqon --check-config --directory beta
```

Initialization creates a **new** directory and exits. Review `beta/server.properties`, `beta/server.settings` and the [Minecraft EULA](https://aka.ms/MinecraftEULA). If you agree, set `eula=true` in `beta/eula.txt`. Run `./zerqon --directory beta` when ready to open the listener. Game data preparation needs Java 25. For a local-only trial use `--init` in a new directory instead.

The public preset binds all IPv4 interfaces on TCP 25565, verifies accounts, allows ten players and starts without a whitelist. View distance is four chunks. For an L4 proxy, set the backend address and [trusted peers](docs/PROXY_PROTOCOL.md) before starting. The server does not change firewall rules.

### What the load test showed

5,000 local protocol clients completed 60 seconds of movement with view distance 8, 128 mobs and zero unexpected disconnects. The world clock advanced **560 ticks in 56.49 seconds (9.91 TPS)**. This was a preloaded flat Creative world with short routes, offline test accounts and no plugins. The result is below 20 TPS. [Method and measurements](docs/benchmarks/view-8.md) · [Raw summary](docs/benchmarks/v8-ship5000.json) · [World checks](docs/benchmarks/v8-ship5000-verification.json)

### Build and extend

Use Rust 1.97 and `cargo build --release --locked`. The executable is in `target/release`. For Java plugins build the host with `python scripts/build-java-plugins.py` using JDK 25. The public preset keeps the Java host off until explicitly enabled. Place trusted Java JARs in `plugins/java-plugins` and WASM modules in `plugins/rust-plugins` under the selected server directory.

[Configuration](docs/CONFIGURATION.md) · [Gameplay](docs/GAMEPLAY.md#english) · [Java API](docs/JAVA_PLUGINS.md) · [Rust API](docs/RUST_PLUGINS.md) · [Paper bridge](docs/JAVA_COMPATIBILITY.md) · [World format](docs/WORLD_STORAGE.md) · [Tests](TEST_REPORT.md)

<a id="russian"></a>
## Русский

Zerqon — сервер Minecraft Java Edition на Rust. Тестируем выживание, сохранение миров, производительность, Java-плагины и модули WebAssembly. Для прямого входа нужен обычный клиент **26.3**. Для 1.21.11 есть [экспериментальный локальный адаптер](docs/PROTOCOL_774.md).

**Начните с нового мира. В ходе беты возможны сбросы прогресса.** Реализована часть механик Minecraft и API Paper. Состояние редстоуна, жидкостей, мобов и меню отражено в [таблице механик](IMPLEMENTATION_STATUS.md). Поддержку конкретных JAR смотрите в [проверках плагинов](docs/PLUGIN_PROBES.md).

### Запуск из ZIP на Windows

Распакуйте архив и откройте PowerShell в папке с исполняемым файлом. На Linux используйте команды из [инструкции](docs/PUBLIC_BETA.md).

```powershell
.\zerqon.exe --init-public-beta --directory beta
.\zerqon.exe --check-config --directory beta
```

Инициализация создаёт новую папку и завершает процесс. Проверьте конфигурацию и прочитайте [Minecraft EULA](https://aka.ms/MinecraftEULA). При согласии укажите `eula=true` в `beta/eula.txt`. Для запуска выполните `.\zerqon.exe --directory beta`. Для подготовки данных игры нужна Java 25. Локальный вариант `--init` по умолчанию слушает только `127.0.0.1`.

Публичный профиль рассчитан на старт с 10 местами. Включены проверка аккаунтов, выживание и мобы, белый список выключен. Обзор 4 чанка. Сервер слушает все IPv4-интерфейсы на TCP 25565. При работе через L4-прокси сначала укажите адрес бэкенда и [доверенные адреса прокси](docs/PROXY_PROTOCOL.md). Правила сетевого экрана ядро не меняет.

В консоли работают `help`, `list`, `plugins`, `tps`, `mspt`, `save-all` и `stop`. Перед резервным копированием остановите процесс и дождитесь `Stopped cleanly`. Миры лежат в `beta/worlds/`.

### Нагрузка и ограничения

5 000 тестовых клиентов завершили минуту движения с обзором 8 и 128 мобами без разрывов. По часам мира получено **9,91 TPS** при цели 20. Использовались короткие маршруты в прогретом плоском мире, Creative, локальная сеть, офлайн-профили и сервер без плагинов. Такой результат не устанавливает лимит онлайна для реального Survival.

[Производительность](PERFORMANCE.md) · [Генерация миров](docs/benchmarks/world-generation.md) · [Размер установки](docs/INSTALL_SIZE.md) · [Консоль](docs/CONSOLE.md) · [Наковальня](docs/ANVIL.md) · [Совместимость](COMPATIBILITY.md) · [Известные проблемы](BUG_TRACKER.md) · [План](ROADMAP.md)

Для сборки из исходников нужны Rust 1.97 и команда `cargo build --release --locked`. Клиенту плагины устанавливать не требуется. Для Java-плагинов на сервере нужен хост и явное включение `java_plugins` в публичном профиле. [Разработка плагинов](docs/JAVA_PLUGINS.md) · [Сборка и запуск](docs/PUBLIC_BETA.md)

## License / Лицензия

[GPL-3.0](LICENSE) · [teighto](https://github.com/teighto)
