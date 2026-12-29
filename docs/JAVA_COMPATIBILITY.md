<a id="java-plugins-and-spark"></a>
# Какие плагины работают в Zerqon

## Русский

Положи JAR в `plugins/java-plugins/`. В `server.settings` включи `java_plugins = true`.
Серверу нужна Java 25. На Windows и Linux с glibc он может скачать её сам.
Для Rust-плагинов есть отдельная папка `plugins/rust-plugins/`.

Запусти `./zerqon` в Linux или `.\zerqon.exe` в Windows.
Если создавал [сервер для теста](PUBLIC_BETA.md) в папке `beta`, меняй файлы в ней
и при запуске добавь `--directory beta`.

Плагины на собственном API Zerqon уже работают. Если хочешь поставить плагин
для Paper, сначала проверь, какие методы ему нужны. В мосте Paper проверили
загрузку плагинов, настройки, команды, отложенные задачи, события входа и
выхода игроков. Плагин может читать часть данных `Player` и `World`. Методы
для работы с инвентарём и изменения мира пока недоступны.

Для [PlaceholderAPI 2.12.3](PLUGIN_PROBES.md) с `api-version: '1.13'` нужны
режим предварительной совместимости и разрешение по SHA-512 конкретного
JAR. Ставь только плагины, которым доверяешь. Они получают права пользователя,
от имени которого ты запустил сервер.

Введи `/tps`, чтобы посмотреть время тика. На Linux можно
[записать профиль CPU](PROFILING.md) и открыть его в spark. На Windows
встроенный профилировщик пока не снимает такие данные.

[Написать Java-плагин](JAVA_PLUGINS.md) · [Написать Rust-плагин](RUST_PLUGINS.md)

## English

Zerqon uses Java 25 for Java plugins. Put trusted JARs in `plugins/java-plugins/`
and Rust plugins in `plugins/rust-plugins/`. Paper support covers a subset of
the API. Check the [tested plugins and limits](PLUGIN_PROBES.md) first.
Use `/tps` for tick times. The native CPU profiler runs on Linux and writes
reports you can open in spark.

[Write a Java plugin](JAVA_PLUGINS.md) · [Write a Rust plugin](RUST_PLUGINS.md)
