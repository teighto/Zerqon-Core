# zerqon-world

<a id="по-русски"></a>

Чанк занимает 16×16 блоков по горизонтали и 24 секции по вертикали, от Y = −64 до Y = 319. В `Section` помещается 4 096 состояний блоков типа `u32`. Порядок индексов YZX задаётся формулой `y * 256 + z * 16 + x`. Однородной секции не нужен массив блоков. В смешанной секции хранятся локальная палитра и упакованные индексы.

`Chunk::flat(x, z, FlatPalette)` создаёт плоский тестовый чанк. На Y = −64 лежит бедрок, выше до 59 включительно идёт камень, на 60–62 земля, на 63 дёрн, дальше воздух. ID блоков передаёт вызывающий код. Генерация рельефа vanilla, сущности, освещение и игровые правила в этот пример не входят.

Подставь в `FlatPalette` реальные ID из загруженного реестра 26.3.

```rust
use zerqon_world::{ChunkWorkers, FlatPalette, WorldStore};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let palette = FlatPalette { air: 0, bedrock: 1, stone: 2, dirt: 3, grass: 4 };
    let workers = ChunkWorkers::new(4, 64)?;
    let mut chunk = workers.try_generate(0, 0, palette)?.wait()?;
    chunk.set_block(0, 64, 0, palette.stone)?;
    let world = WorldStore::open("world")?;
    world.save(&chunk)?;
    workers.shutdown()?;
    Ok(())
}
```

## Потоки и память

`ChunkWorkers` запускает фиксированное число потоков с ограниченной очередью. Через `try_submit` можно передать собственную блокирующую задачу загрузки или генерации со всеми нужными ей данными.

- При `QueueFull` приостанови отправку новых задач. Если задача завершилась паникой, получишь `WorkerPanicked`.
- Ограничивай число выданных билетов. Каждый билет удерживает готовый результат до получения. Если отбросить билет, уже запущенная задача продолжит работу.
- `shutdown` и `Drop` дожидаются завершения всех принятых задач и рабочих потоков. Зависшая задача заблокирует остановку.

`ChunkCache::with_limits(chunks, bytes)` ограничивает число чанков и суммарный размер их структур и палитр. Кэш возвращает вытесненные чанки, чтобы вызывающий код мог сохранить изменения. В лимит не входят расходы хеш-таблицы, аллокатора и ссылки, оставшиеся у вызывающего кода. По этому числу нельзя судить о памяти всего процесса.

<a id="storage"></a>

## Хранилище

`WorldStore::open` удерживает блокировку `world.lock` до закрытия хранилища. Чанки лежат в `chunks.redb`. Каждая запись содержит палитру Zerqon, координаты и CRC32. При чтении проверяются размер записи, длина палитры и каждый упакованный индекс. Повреждение данных возвращает ошибку. Для отсутствующего чанка результат зависит от происхождения мира.

| Мир | Результат |
| --- | --- |
| Созданный Zerqon | `None` |
| Импортированный | `MissingImportedChunk` |

`snapshot` фиксирует ревизии для чтения. `commit` сверяет их и одной транзакцией записывает затронутые чанки и результат операции. По умолчанию изменения сразу сохраняются на диск. При отложенной записи вызывай `WorldStore::sync`. У измерений общая база, поэтому параллельные вызовы `sync` ждут завершения предыдущей синхронизации.

Симуляция мира задаёт порядок обновлений. Вызывающий код обрабатывает конфликты транзакций и сверяет ID состояний с активным реестром, прежде чем менять блоки или отправлять их клиентам.

При открытии старого мира хранилище переносит чанки из `.zqc` в базу и оставляет исходные файлы. Импорт тоже создаёт `.zqc` при подготовке нового каталога. См. [правила переноса и восстановления](../../docs/WORLD_STORAGE.md).

<a id="checks"></a>

## Проверка

```sh
cargo test -p zerqon-world --locked
cargo clippy -p zerqon-world --all-targets --locked -- -D warnings
cargo run -p zerqon-world --release --locked --example world_bench -- 10000 4
```

`world_bench` измеряет генерацию плоских чанков, декодирование и размер памяти, выделенной под данные секций. Игровая логика, сеть и RSS в замер не входят. Сравнивай результаты на одной машине при одинаковой нагрузке.

## Ordinary terrain block loading

Для замера чтения обычного рельефа нужен отдельный мир vanilla с фиксированным seed. Используй `--accept-eula`, только если принимаешь условия Minecraft. Для release-сборки в Linux нужен [набор инструментов musl](../../docs/CONFIGURATION.md).

```sh
python scripts/generate-test-world.py --server-jar .cache/vanilla/26.3/server.jar \
  --directory .local/ordinary-vanilla --terrain normal --seed 20261108 --accept-eula
```

Создай отдельный каталог для Zerqon.

```sh
cargo run --release --locked -- --directory .local/ordinary-import --init
```

В `.local/ordinary-import/server.properties` задай `level-type=flat` и оставь `level-name=world`. После принятия EULA укажи `eula=true` в `.local/ordinary-import/eula.txt`. Останови исходный сервер. [Импорт блоков](../../docs/WORLD_IMPORT.md) создаст новый мир в `worlds/world`. Этот каталог не должен существовать до импорта.

```sh
cargo run --release --locked -- --directory .local/ordinary-import \
  --import-blocks .local/ordinary-vanilla/world
```

Выбери 256 готовых чанков, подготовь базу и запусти замер. Для результатов нужен новый каталог.

```sh
python scripts/prepare-world-benchmark.py --world .local/ordinary-import/worlds/world \
  --rectangle 0 0 15 15 --output .local/ordinary-selection.json
cargo build -p zerqon-world --example ordinary_load_bench --release --locked \
  --target x86_64-unknown-linux-musl
target/x86_64-unknown-linux-musl/release/examples/ordinary_load_bench \
  --prepare-store .local/ordinary-import/worlds/world .local/ordinary-selection.json
python scripts/benchmark-world-load.py \
  --binary target/x86_64-unknown-linux-musl/release/examples/ordinary_load_bench \
  --world .local/ordinary-import/worlds/world --selection .local/ordinary-selection.json \
  --settings .local/ordinary-import/server.settings --output .local/ordinary-results
```

В Linux скрипт запускает отдельный процесс для каждого прогона с одним, четырьмя и заданным в настройках числом рабочих потоков мира. Перед замером данные прогреваются. Кэш страниц ОС между прогонами остаётся на месте.

| Метрика | Что в неё входит |
| --- | --- |
| Время чтения | Чтение из хранилища и декодирование блоков после прогрева. Подготовка базы, сверка хешей и остановка исключены |
| Время CPU | Весь прогон, включая подготовку и остановку |
| Пик RSS | Счётчики Linux для самого процесса Rust после закрытия базы. Сырое значение `wait4` записано отдельно, так как может включать память запускающего процесса |

До и после каждого прогона скрипт сверяет хеши всех выбранных чанков. В результатах остаются отдельные прогоны, медиана и диапазон значений. Генерация и предгенерация рельефа, обработка биомов и света, сущности и отправка по сети здесь не измеряются.
