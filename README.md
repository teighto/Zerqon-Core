# Zerqon

Ядро сервера **Minecraft Java 26.3** на Rust. Подходит обычный клиент без модов.

[Скачать](https://github.com/teighto/Zerqon-Core/releases) · [Команды](docs/CONSOLE.md) · [Настройки](docs/CONFIGURATION.md) · [PROXY v1/v2](docs/PROXY_PROTOCOL.md) · [Сообщить о баге](https://github.com/teighto/Zerqon-Core/issues)

## Запуск

Скачай один файл и положи в пустую папку.

| Система | Файл | Как запустить |
|---|---|---|
| Windows x64 | `zerqon.exe` | Двойной клик |
| Linux x64 | `zerqon` | `chmod +x zerqon`, затем `./zerqon` |

При первом запуске сервер спросит только про [EULA](https://aka.ms/MinecraftEULA). Настройки появятся в `server.properties` и `server.settings`.

На своём компьютере заходи на `localhost:25565`. [Как открыть сервер на хостинге](docs/PUBLIC_BETA.md).

## TPS при 5 000 ботах

![TPS при обзоре 1 и 8 чанков](docs/images/beta-players.svg)

Ryzen 9 9900X · 32 ГБ · Windows · [Условия теста](docs/benchmarks/public-beta.md) · [Данные](docs/benchmarks/public-beta.json)

[Что работает](IMPLEMENTATION_STATUS.md) · [Rust SDK](sdk/rust/README.md) · [Java-плагины](docs/JAVA_COMPATIBILITY.md) · [Что изменилось](CHANGELOG.md) · [GPL-3.0](LICENSE)
