<a id="java-plugins-and-spark"></a>
# Какие плагины работают в Zerqon

## Русский

Положи JAR в `plugins/java-plugins/`. В `server.settings` включи `java_plugins = true`.
Серверу нужна Java 25. На Windows и Linux с glibc он может скачать её сам.
Для Rust-плагинов есть отдельная папка `plugins/rust-plugins/`.

Запусти `./zerqon` в Linux или `.\zerqon.exe` в Windows.
Если создавал [сервер для теста](PUBLIC_BETA.md) в папке `beta`, меняй файлы в ней
и при запуске добавь `--directory beta`.

Плагины на собственном API Zerqon уже работают. Плагины для Bukkit, Spigot и
Paper работают через мост, но он поддерживает не весь API. Если плагин вызовет
метод, которого нет, в консоли появится его точное имя.

| Плагин | Что проверили на живом сервере |
|---|---|
| WorldEdit 7.4.6 | Выделение, `//set`, `//copy`, `//paste`, `//undo`, подсказки команд. Содержимое сундуков и текст табличек не копируются. |
| WorldGuard 7.0.17 | Чужой игрок не ломает, не ставит и не открывает блоки в регионе. Работают запреты взрывов, пожара, опадания листвы, таяния и роста травы. |

Плагины могут менять блоки, инвентари, окна, атрибуты, достижения, известные
рецепты и статистику. Пока нельзя добавлять свои рецепты, менять биомы и
эффекты мобов, а также регистрировать команды через Brigadier. Не запустятся
плагины, которым нужны внутренние классы сервера (NMS), например TAB и ViaVersion.

Для [PlaceholderAPI 2.12.3](PLUGIN_PROBES.md) с `api-version: '1.13'` нужны
режим предварительной совместимости и разрешение по SHA-512 конкретного
JAR. Ставь только плагины, которым доверяешь. Они получают права пользователя,
от имени которого ты запустил сервер.

Введи `/tps`, `/mspt` или `/spark health`, чтобы посмотреть нагрузку. На Linux можно
[записать профиль CPU](PROFILING.md) и открыть его в spark. На Windows
встроенный профилировщик пока не снимает такие данные.

[Написать Java-плагин](JAVA_PLUGINS.md) · [Написать Rust-плагин](RUST_PLUGINS.md)

## English

Zerqon uses Java 25 for Java plugins. Put trusted JARs in `plugins/java-plugins/`
and Rust plugins in `plugins/rust-plugins/`. Paper support covers a subset of
the API. Check the [tested plugins and limits](PLUGIN_PROBES.md) first.
Use `/tps`, `/mspt` or `/spark health` to check the load. The native CPU profiler runs on Linux and writes
reports you can open in spark.

[Write a Java plugin](JAVA_PLUGINS.md) · [Write a Rust plugin](RUST_PLUGINS.md)
