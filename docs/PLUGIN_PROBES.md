# Проверка Java-плагинов на локальном хосте

20 декабря 2026 года, Windows x64, Java 25.0.4, Zerqon Java Host 0.0.1, JSON-протокол 2. В процессе загружен Paper API `26.3.build.242-stable`. Массовая проверка девяти выпусков использует изолированные процессы Java. Дополнительная проверка PlaceholderAPI запускает Rust-сервер и клиента на loopback.

## Контрольный плагин

`PaperProbe` собран через `javac --release 21` с [Paper API 1.21.11, сборка 92](https://artifactory.papermc.io/artifactory/api/storage/universe/io/papermc/paper/paper-api/1.21.11-R0.1-SNAPSHOT/paper-api-1.21.11-R0.1-20261212.192922-92.jar). В compile classpath нет моста или Paper API 26.3. Общие библиотеки взяты из поставки проекта.

По умолчанию хост требует `api-version: '26.3'`. При `paper_1_21_11_preview = true` в корне `server.settings` хост дополнительно допускает точное значение `'1.21.11'`. Для автономного запуска хоста используется JVM-параметр `-Dzerqon.paper.experimental-1-21=true`. Для декларации `'1.13'` нужна также явная запись SHA-512 в локальном списке совместимости. Включать режим следует только для доверенных плагинов. Преобразования байткода, NMS и отдельной среды выполнения Paper 1.21.11 в этом режиме нет.

| Проверка | Фактический результат |
|---|---|
| Проверка декларации API | Без опции 1.21.11 отклонена. С опцией 1.21.11 принята, версии 1.12, 1.13, 1.21.4, 26.4 и отсутствие версии отклонены |
| Загрузка и активация | Контрольный плагин включён, вызван `onEnable`, сохранён YAML с полем `enabled: true` |
| Синхронный планировщик, команды и псевдоним | За три тика два повтора и одна отложенная задача. Ответ на `/p` равен `hello:2:1:CONSOLE:p` |
| События | `/probe event` дал `lowmonitor:true`. Низкий приоритет отменил событие, обработчик с `ignoreCancelled` пропущен, монитор вызван |
| Выключение | Получен ответ с `enabled=false`, процесс завершился с кодом 0 |

Отдельные проверки моста охватывают `Server.getConsoleSender()`, запись строк и Adventure-компонентов в журнал, очистку после сбоя конструктора, откат неудачного включения и зависимости. При ошибке конструктора мост сообщает тип первопричины и имя отсутствующего API при наличии диагностики моста.

## Девять публичных выпусков

Все JAR взяты с Modrinth из выпусков, отмеченных для MC 1.21.11 и Bukkit, Spigot или Paper. [Фиксированные URL и SHA-512](../tools/paper-bridge/tests/releases.lock.json) соответствуют проверенным байтам. Файлы переименованы согласно формату имени Java Host. Код и `plugin.yml` не изменялись.

В режиме по умолчанию все девять JAR отклонены на проверке `api-version`. С одной опцией предварительной совместимости и без списка SHA-512 **0 из 9 включились**. На каждую тестовую команду хост вернул `plugin not found`. Работоспособность хоста после отказа проверялась через `list`, `tick`, вызов команды, `shutdown` и код завершения процесса.

| Плагин и лицензия | api-version | Команда | Причина отказа в режиме предварительной совместимости |
|---|---|---|---|
| [LuckPerms 5.5.95 Bukkit](https://modrinth.com/plugin/luckperms/version/kDV5uNjT), MIT | 1.13 | `/lp listgroups` | Декларация API |
| [PlaceholderAPI 2.12.3](https://modrinth.com/plugin/placeholderapi/version/pIvQcXW8), GPL-3.0-only | 1.13 | `/papi list` | Декларация API |
| [DeluxeMenus 1.14.1](https://modrinth.com/plugin/deluxemenus/version/PNKQ6RMs), MIT | 1.13 | `/dm list` | Декларация API |
| [WorldEdit 7.4.6](https://modrinth.com/plugin/worldedit/version/YFnqiUlL), GPL-3.0-only | 1.21.4 | `/worldedit version` | Декларация API |
| [WorldGuard 7.0.17](https://modrinth.com/plugin/worldguard/version/pI4UHLJL), LGPL-3.0-only | 1.21.11 | `/worldguard version` | Прошёл проверку версии. Обязательная зависимость WorldEdit не загрузилась |
| [EssentialsX 2.22.0](https://modrinth.com/plugin/essentialsx/version/nY6VN1XH), GPL-3.0-only | 1.13 | `/list` | Декларация API |
| [TAB 6.3.0](https://modrinth.com/plugin/tab-was-taken/version/mhcHVbI0), Apache-2.0 | 1.13 | `/tab list` | Декларация API |
| [ViaVersion 5.13.2](https://modrinth.com/plugin/viaversion/version/kKCCUxhD), GPL-3.0-or-later | 1.13 | `/viaversion list` | Декларация API |
| [ViaBackwards 5.13.2](https://modrinth.com/plugin/viabackwards/version/dEwi3U1a), GPL-3.0-only | 1.13 | `/viabackwards help` | Декларация API |

## PlaceholderAPI на Rust-сервере

В отдельном запуске неизменённого [PlaceholderAPI 2.12.3](https://modrinth.com/plugin/placeholderapi/version/pIvQcXW8) проверены регистрация команды, регистрация [внутреннего расширения](https://github.com/PlaceholderAPI/PlaceholderAPI/wiki/PlaceholderExpansion), подстановка в строку и отслеживание реальных сессий. Потребитель `PlaceholderConsumer.java` компилируется с `--release 21` против Paper API 1.21.11 и JAR PlaceholderAPI. Он объявляет обязательную зависимость от PlaceholderAPI. Встроенных расширений самого PlaceholderAPI для этой проверки не требуется.

| Проверка | Результат |
|---|---|
| Проверка разрешения | Без preview, с неверным хешем и с некорректной строкой хост отклонил 1.13 |
| Загрузка | При совпадении хеша Rust сообщил о загрузке `placeholderapi`, затем `consumer` |
| `/papi version`, `/papi list` | Получены версия `2.12.3` и активное расширение `zerqon` |
| `/papi parse --null %zerqon_online%` | До входа 0, после входа клиента протокола 777 и получения 9 чанков 1, после выхода 0 |
| Команда зависимого плагина `/consume %zerqon_server%/%zerqon_online%/%zerqon_unknown%` | `Zerqon/1/%zerqon_unknown%`. Зарегистрированные параметры раскрыты, неизвестный сохранён |
| Остановка | Сервер завершился штатно с кодом 0 |

Условие для этого запуска — включённая настройка `paper_1_21_11_preview` и локальный файл `config/paper-compatibility` в каталоге сервера. Для каждой явно проверенной сборки с декларацией 1.13 используется отдельная строка `1.13 <SHA-512>`. Между полями один пробел. Допускаются пустые строки и комментарии с `#`, максимальный размер файла 16 КиБ. Хеш именно протестированного JAR можно взять из [releases.lock.json](../tools/paper-bridge/tests/releases.lock.json) в поле `placeholderapi.sha512`. Обновлённый файл JAR потребует повторной проверки и нового разрешения. Удаление строки и перезапуск возвращают запрет этого артефакта. Плагины выполняются с полномочиями процесса. Список разрешений не заменяет изоляцию и не гарантирует безопасность кода.

В тестовом профиле отключены eCloud, обновления и bStats, оставлена включённой штатная проверка расширений. Доступ к внешним ресурсам ограничен прокси Java. Прямая проба JVM зафиксировала отказ в загрузке удалённого списка для проверки вредоносных расширений. Защитные проверки не изменялись. Внешние расширения, загрузка из eCloud, модификации игрового состояния и работа под нагрузкой в этой проверке не оценивались.

Мост вызывает `ServerLoadEvent.STARTUP` при первом завершении загрузки Paper-плагинов. Дочерние права вычисляются из деклараций при включении и выключении. Контрольные тесты охватывают вложенные положительные и отрицательные связи и удаление прав. Синхронные задачи `GlobalRegionScheduler` и `RegionScheduler` обрабатываются на единственном потоке хоста. [AsyncScheduler](https://javadocs.papermc.io/paper/26.3/io/papermc/paper/threadedregions/scheduler/AsyncScheduler.html) использует два рабочих потока без доступа к native-контексту. Лимит новых планировщиков Paper — суммарно 4096 задач. Проверены отмена и повторение, очередь на следующий тик, возврат из фонового вызова на основной поток и отмена при выгрузке. Параллельное исполнение регионов Folia и `EntityScheduler` не реализованы.

### Дополнительная диагностика в отдельной копии до доработки моста

В исследовательской сборке на время прогона принимались также декларации 1.13 и 1.21.4. Ни одна из них не разрешена безусловно в текущей поставке. Ниже зафиксированы первоначальные причины отказов.

* LuckPerms пытался скачать зависимости через Maven. При недоступной внешней сети не найден `me.lucko.luckperms.lib.adventure.translation.Translator`. Требуется отдельное испытание с заранее подготовленными зависимостями.
* PlaceholderAPI требует `Server.getRegionScheduler()`. DeluxeMenus сообщил об отсутствии интеграции с PlaceholderAPI и NMS, при выключении вызвал неподдерживаемый `Server.getMessenger()`.
* WorldEdit остановился на `Server.getHelpMap()`. WorldGuard остался без зависимости.
* EssentialsX требует дочерние разрешения для `essentials.*`.
* TAB после реализации `Server.getConsoleSender()` зарегистрировал `/tab` и вернул `enabled=true`. В журнале плагин сообщил о сбое внутренней инициализации для Paper 26.3. Команда не дала ответа. Это неудачная проверка работоспособности.
* ViaVersion требует `io.netty.util.concurrent.GenericFutureListener`. ViaBackwards остался без зависимости. Совместимость с сетевым стеком Rust этими пробами не подтверждена.

## Повторение

Нужны JDK 25 в PATH, Python 3 и собранный Java Host с библиотеками проекта. Запускайте в тестовой среде. Плагины выполняются с правами текущего пользователя. Сценарий убирает лишние переменные окружения, подменяет домашний каталог процесса на временный и направляет Java HTTP(S)/SOCKS на локальный порт 1. Эти меры не обеспечивают изоляцию на уровне ОС.

```powershell
python tools/paper-bridge/tests/probe_releases.py --control --fetch
python tools/paper-bridge/tests/probe_releases.py --fetch
python tools/paper-bridge/tests/probe_releases.py --experimental
python tools/paper-bridge/tests/probe_placeholder.py --fetch
```

Флаг `--fetch` скачивает только отсутствующие зависимости. Без него сценарий использует локальные файлы и заново сверяет контрольные суммы. `--control` завершается ошибкой при расхождении с ожидаемым поведением контрольного плагина. Прогоны публичных JAR записывают результаты в `target/validation/plugins/default.json` и `experimental.json`. Код 0 в этих двух прогонах означает, что хост ответил на запросы и завершился штатно. Результат каждого плагина проверяется по полям `enabled`, `error`, `actions` и журналу `stderr`.

Для `probe_placeholder.py` нужны Python 3.11+, подготовленные данные `python scripts/prepare-data.py`, библиотеки из `python scripts/build-java-plugins.py` и сервер в `target/release` либо путь через `--server`. Тест запускает временный локальный offline-сервер с `eula=true` и оставляет журнал в `target/validation/plugins/placeholder-live.log`. Перед запуском ознакомьтесь с [Minecraft EULA](https://aka.ms/MinecraftEULA).
