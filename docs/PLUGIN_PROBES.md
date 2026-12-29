<a id="проверка-java-плагинов-на-локальном-хосте"></a>
# Какие Java-плагины удалось запустить

Без отдельных разрешений ни один из девяти плагинов с Modrinth не
включился. Для **PlaceholderAPI 2.12.3** проверили ещё один вариант —
разрешили конкретный JAR по его хешу. На Rust-сервере плагин показал
реальное число игроков до входа, во время игры и после выхода.

Проверки прошли 20 декабря 2026 года на Windows x64 с Java 25.0.4,
Zerqon Java Host 0.0.1, JSON-протоколом 2 и Paper API `26.3.build.242-stable`.
Девять выпусков проверяли в отдельных процессах Java. Для проверки команд
PlaceholderAPI запустили сервер и клиента на одном компьютере.

## Контрольный плагин

Тестовый `PaperProbe` собрали командой `javac --release 21` с
[Paper API 1.21.11, сборка 92](https://artifactory.papermc.io/artifactory/api/storage/universe/io/papermc/paper/paper-api/1.21.11-R0.1-SNAPSHOT/paper-api-1.21.11-R0.1-20261212.192922-92.jar).
Взяли общие библиотеки из проекта. При компиляции не подключали мост
и Paper API 26.3.

По умолчанию хост требует `api-version: '26.3'`. Если ты добавишь
`paper_1_21_11_preview = true` в начало `server.settings`, хост
примет и точную версию `'1.21.11'`. При отдельном запуске JVM используй
`-Dzerqon.paper.experimental-1-21=true`. Версия `'1.13'` требует ещё и
совпадения SHA-512. Хост оставляет API 26.3, не преобразует байткод
и не поддерживает NMS. Отдельная среда Paper 1.21.11 не запускается.

| Что проверили | Что получилось |
|---|---|
| Версия API | Без опции хост отклонил 1.21.11. С опцией принял 1.21.11, отклонил 1.12, 1.13 без хеша, 1.21.4, 26.4 и JAR без версии. |
| Запуск | Хост вызвал `onEnable`. Плагин сохранил YAML с полем `enabled: true`. |
| Задачи и псевдонимы | За три тика повторяемая задача сработала дважды, отложенная один раз. Ответ на `/p` — `hello:2:1:CONSOLE:p`. |
| События | На `/probe event` получен ответ `lowmonitor:true`. Обработчик низкого приоритета отменил событие. Обработчик с `ignoreCancelled` не вызвался, монитор вызвался. |
| Выключение | Хост вернул `enabled=false` и завершился с кодом 0. |

Отдельно проверили `Server.getConsoleSender()`, запись строк и компонентов
Adventure в журнал, зависимости и очистку после сбоя конструктора или
включения плагина. Если конструктор падает, мост указывает тип исходной
ошибки и, когда причина известна, имя недоступного метода.

## Девять публичных выпусков

На Modrinth выбрали выпуски для Minecraft 1.21.11 и Bukkit, Spigot или
Paper. Для каждого сохранили [URL и SHA-512](../tools/paper-bridge/tests/releases.lock.json).
Файлы переименовали по правилам Java Host. Код и `plugin.yml` не меняли.

В обычном режиме все девять JAR не прошли проверку `api-version`.
В таблице показан результат с включённым preview без списка разрешённых
хешей. На каждую команду хост ответил `plugin not found`. После отказа
проверили `list`, `tick`, команды, `shutdown` и код выхода процесса.

| Плагин и лицензия | api-version | Команда | Почему не запустился |
|---|---|---|---|
| [LuckPerms 5.5.95 Bukkit](https://modrinth.com/plugin/luckperms/version/kDV5uNjT), MIT | 1.13 | `/lp listgroups` | Версия API |
| [PlaceholderAPI 2.12.3](https://modrinth.com/plugin/placeholderapi/version/pIvQcXW8), GPL-3.0-only | 1.13 | `/papi list` | Версия API |
| [DeluxeMenus 1.14.1](https://modrinth.com/plugin/deluxemenus/version/PNKQ6RMs), MIT | 1.13 | `/dm list` | Версия API |
| [WorldEdit 7.4.6](https://modrinth.com/plugin/worldedit/version/YFnqiUlL), GPL-3.0-only | 1.21.4 | `/worldedit version` | Версия API |
| [WorldGuard 7.0.17](https://modrinth.com/plugin/worldguard/version/pI4UHLJL), LGPL-3.0-only | 1.21.11 | `/worldguard version` | Версия подходит, но нужен WorldEdit |
| [EssentialsX 2.22.0](https://modrinth.com/plugin/essentialsx/version/nY6VN1XH), GPL-3.0-only | 1.13 | `/list` | Версия API |
| [TAB 6.3.0](https://modrinth.com/plugin/tab-was-taken/version/mhcHVbI0), Apache-2.0 | 1.13 | `/tab list` | Версия API |
| [ViaVersion 5.13.2](https://modrinth.com/plugin/viaversion/version/kKCCUxhD), GPL-3.0-or-later | 1.13 | `/viaversion list` | Версия API |
| [ViaBackwards 5.13.2](https://modrinth.com/plugin/viabackwards/version/dEwi3U1a), GPL-3.0-only | 1.13 | `/viabackwards help` | Версия API |

## PlaceholderAPI на Rust-сервере

Для отдельного теста взяли тот же [PlaceholderAPI 2.12.3](https://modrinth.com/plugin/placeholderapi/version/pIvQcXW8).
Собрали второй плагин `PlaceholderConsumer.java` с `--release 21`, Paper API
1.21.11 и JAR PlaceholderAPI. Он требует PlaceholderAPI и регистрирует
своё [внутреннее расширение](https://github.com/PlaceholderAPI/PlaceholderAPI/wiki/PlaceholderExpansion)
`zerqon`. Скачивать дополнительные расширения для теста не нужно.

| Проверка | Результат |
|---|---|
| Разрешение | Без preview, с неверным хешем или с ошибкой в строке хост отклонил плагин для 1.13. |
| Загрузка | При совпадении хеша сервер сначала загрузил `placeholderapi`, затем `consumer`. |
| `/papi version` и `/papi list` | Версия `2.12.3`, активно расширение `zerqon`. |
| `/papi parse --null %zerqon_online%` | До входа 0. Клиент протокола 777 вошёл и получил 9 чанков — стало 1. После выхода снова 0. |
| `/consume %zerqon_server%/%zerqon_online%/%zerqon_unknown%` | Получили `Zerqon/1/%zerqon_unknown%`. Неизвестный параметр остался в строке. |
| Остановка | Сервер завершился с кодом 0. |

### Как разрешить проверенный JAR

1. Включи `paper_1_21_11_preview` и создай в каталоге сервера файл
   `config/paper-compatibility`.
2. Проверь SHA-512 своего JAR. Для протестированной сборки хеш указан
   в поле `placeholderapi.sha512` файла [releases.lock.json](../tools/paper-bridge/tests/releases.lock.json).
3. Запиши строку `1.13 <SHA-512>`. Замени поле в скобках хешем, оставь
   один пробел между версией и хешем. Для каждого JAR нужна отдельная
   строка. Можно добавлять пустые строки и комментарии с `#`. Размер
   файла ограничен 16 КиБ.
4. Перезапусти сервер. Если заменишь JAR, проверь новый файл и добавь
   его хеш. Чтобы отозвать разрешение, удали строку и перезапусти сервер.

Разрешай только плагины, которым доверяешь. Хеш помогает узнать конкретную
сборку. Плагин по-прежнему может выполнять код с правами процесса Java.

В тесте отключили eCloud, обновления и bStats. Проверку расширений
оставили включённой. Из-за ограничений сети JVM не смогла скачать список
вредоносных расширений. Внешние расширения, загрузку из eCloud, изменения
в игре и работу под нагрузкой здесь не проверяли.

### Что ещё проверили в мосте

Когда первая загрузка плагинов Paper заканчивается, мост отправляет
`ServerLoadEvent.STARTUP`. При включении и выключении он пересчитывает
дочерние права. Тесты охватывают вложенные разрешения, запреты и удаление прав.

`GlobalRegionScheduler` и `RegionScheduler` выполняют задачи на общем
потоке хоста. У [AsyncScheduler](https://javadocs.papermc.io/paper/26.3/io/papermc/paper/threadedregions/scheduler/AsyncScheduler.html)
два рабочих потока без доступа к запросам Rust. У трёх планировщиков
общий лимит 4096 задач. Проверили повторение, отмену, перенос на следующий
тик, возврат из фонового вызова на основной поток и отмену при выгрузке.
Параллельные регионы Folia и `EntityScheduler` не поддерживаются.

<a id="дополнительная-диагностика-в-отдельной-копии-до-доработки-моста"></a>
### Где останавливались плагины до доработки моста

В отдельной копии на время теста разрешили версии 1.13 и 1.21.4.
В обычной поставке такого общего разрешения нет.

* LuckPerms попытался скачать зависимости через Maven. Без сети не нашёл
  `me.lucko.luckperms.lib.adventure.translation.Translator`. Проверку с заранее
  скачанными зависимостями ещё не проводили.
* PlaceholderAPI понадобился `Server.getRegionScheduler()`. Этот вызов теперь
  работает. DeluxeMenus сообщил, что ему нужны PlaceholderAPI и NMS,
  а при выключении вызвал неподдерживаемый `Server.getMessenger()`.
* WorldEdit остановился на `Server.getHelpMap()`. Без WorldEdit не стартовал WorldGuard.
* EssentialsX потребовал дочерние права для `essentials.*`. После доработки
  этого механизма полную работу EssentialsX не проверяли.
* TAB после добавления `Server.getConsoleSender()` зарегистрировал `/tab`
  и вернул `enabled=true`. При этом журнал показал ошибку запуска для
  Paper 26.3. Команда не ответила, поэтому тест не прошёл.
* ViaVersion потребовал `io.netty.util.concurrent.GenericFutureListener`.
  ViaBackwards остался без зависимости. Совместимость с сетью Rust не подтверждена.

## Повторение

Запускай тесты из корня проекта в отдельной среде. Нужны Python 3 и
JDK 25 в PATH, а также собранный Java Host с библиотеками. Скрипт очищает
лишние переменные окружения, задаёт временную домашнюю папку и направляет
Java HTTP(S)/SOCKS на локальный порт 1. Это не обеспечивает изоляцию на уровне ОС.

Для `probe_placeholder.py` нужны Python 3.11+, данные из
`python scripts/prepare-data.py`, библиотеки из
`python scripts/build-java-plugins.py` и сервер в `target/release`.
Другой путь укажи через `--server`. Перед запуском прочитай
[Minecraft EULA](https://aka.ms/MinecraftEULA). Скрипт создаёт временный
локальный offline-сервер с `eula=true`.

```powershell
python tools/paper-bridge/tests/probe_releases.py --control --fetch
python tools/paper-bridge/tests/probe_releases.py --fetch
python tools/paper-bridge/tests/probe_releases.py --experimental
python tools/paper-bridge/tests/probe_placeholder.py --fetch
```

Флаг `--fetch` скачивает только недостающие файлы. Без него скрипт заново
сверяет контрольные суммы файлов из кэша. С `--control` любое расхождение
с ожидаемым результатом завершает проверку с ошибкой.

Результаты двух запусков для публичных JAR лежат в
`target/validation/plugins/default.json` и `experimental.json`.
Код 0 означает, что хост ответил и завершился штатно. Для каждого
плагина смотри `enabled`, `error`, `actions` и журнал `stderr`.
Журнал теста PlaceholderAPI — `target/validation/plugins/placeholder-live.log`.
