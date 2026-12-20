# Zerqon

Ядро сервера **Minecraft Java 26.3** на Rust. Windows и Linux x86‑64. Для игры нужен обычный клиент без модов.

[Скачать бету](https://github.com/teighto/Zerqon-Core/releases) · [Команды](docs/CONSOLE.md) · [Настройки](docs/CONFIGURATION.md) · [PROXY v1/v2](docs/PROXY_PROTOCOL.md) · [Сообщить о баге](https://github.com/teighto/Zerqon-Core/issues)

## Запуск

Распакуй ZIP. В папке сервера выполни команду для своей системы.

**Windows**
```powershell
.\zerqon.exe --init-public-beta --directory beta
```

**Linux**
```sh
chmod +x zerqon
./zerqon --init-public-beta --directory beta
```

Если согласен с [EULA](https://aka.ms/MinecraftEULA), поставь `eula=true` в `beta/eula.txt`. Теперь запускай сервер без `--init-public-beta`.

| Windows | Linux |
|---|---|
| `.\zerqon.exe --directory beta` | `./zerqon --directory beta` |

Заходи по адресу `localhost` или по IP хостинга. Порт `25565`. Сервер открыт для всех с лицензией. По умолчанию — выживание и 10 мест.

## TPS при 5 000 ботах

![1 чанк без мобов — 19,52 TPS. 8 чанков со 128 мобами — 9,84 TPS.](docs/images/beta-players.svg)

Ryzen 9 9900X · 32 ГБ · Windows · [Условия теста](docs/benchmarks/public-beta.md) · [Данные](docs/benchmarks/public-beta.json)

[Запуск на хостинге](docs/PUBLIC_BETA.md) · [Плагины](docs/JAVA_COMPATIBILITY.md) · [Что пока не работает](IMPLEMENTATION_STATUS.md) · [Список изменений](CHANGELOG.md) · [GPL-3.0](LICENSE)
