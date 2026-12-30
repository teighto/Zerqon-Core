<a id="block-data-export"></a>

# Экспорт данных блоков

`generate.py` запускает `BlockDataExporter.java` с оригинальным сервером Minecraft 26.3 и готовит компактный каталог для `zerqon-blocks`. При работе сервера Rust читает встроенные данные напрямую.

## Проверка и обновление

Нужны Python 3 и JDK 25. В корне репозитория запусти `python scripts/prepare-data.py`, чтобы подготовить `.cache/vanilla/26.3`. Для других путей используй `--data PATH`, `--java PATH` и `--javac PATH`.

Для проверки без перезаписи файлов выполни команды ниже.

```sh
python tools/block-data/generate.py --check
python tools/block-data/generate-light.py --check
python tools/block-data/generate-fire.py --check
python tools/block-data/generate-support.py --check
python tools/block-data/generate-loot.py --check
python tools/block-data/generate-advancements.py --check
python tools/block-data/generate-push.py --check
```

`--check` сравнивает заново полученные данные, контрольную сумму каталога и эталонные примеры ступеней с файлами репозитория. Чтобы обновить эти файлы, выполни команды без флага.

```sh
python tools/block-data/generate.py
python tools/block-data/generate-light.py
python tools/block-data/generate-fire.py
python tools/block-data/generate-support.py
python tools/block-data/generate-loot.py
python tools/block-data/generate-advancements.py
python tools/block-data/generate-push.py
```

## Что попадает в каталог

Экспорт сохраняет ID реестров, допустимые значения свойств, области столкновения, соответствие предметов блокам и поддерживаемые варианты поведения. Для проверки снега экспортёр берёт тег `minecraft:snow` из проверенного JAR и вызывает `SnowyBlock.updateShape` для 180 вариантов соседства.

Для огня `FireFacts.java` проверяет, служит ли верхняя грань опорой и цепляется ли пламя за блок сбоку. В `fire-26.3.bin` на эти ответы отведено по два бита на каждое из 35 723 состояний.

Динамические формы отмечены отдельно. Использовать их как обычные статические области нельзя. Особые методы разрушения блоков предметами пока не поддерживаются, даже если исходный компонент TOOL разрешает добычу.

## Установка и добыча блоков

`support-26.3.zlib` описывает, на чём держится каждый блок: опорные грани всех 35 723 состояний, классы оригинала, которые отвечают за установку и реакцию на соседей, взрывостойкость, звук установки и нужные теги. Файл готовит `generate-support.py`.

`loot-26.3.json.zlib` содержит таблицы добычи оригинала. Их упаковывает `generate-loot.py`, а сервер вычисляет выпадающие предметы по ним.

`advancements-26.3.json.zlib` содержит достижения оригинала и условия, которые открывают рецепты. Их упаковывает `generate-advancements.py`.

`push-26.3.bin` записывает `generate-push.py`. Программа `PushFacts.java` спрашивает у оригинала, как каждое состояние блока отвечает поршню: двигается, ломается, стоит на месте или только отталкивается.

`generate-placement.py` запускает оригинальный сервер и записывает результат установки каждого блока на разные опоры, под разными углами, в воде и рядом с таким же блоком. Полная запись содержит больше полумиллиона случаев, двадцатая часть лежит в `crates/zerqon-blocks/tests/fixtures/placement-26.3.zlib`, и с ней сверяется обычный запуск тестов. Для новой записи передай свой принятый `eula.txt`.

```sh
python tools/block-data/generate-placement.py --eula PATH/eula.txt --output facts.txt
ZERQON_FACTS=$PWD/facts.txt cargo test --release -p zerqon-blocks --test vanilla
```

## Освещение

`light-26.3.bin` хранит излучение и ослабление света. Для каждой пары профилей экспортёр проверяет через открытый API игры, перекрывают ли смежные грани путь свету. Геометрия остаётся в процессе Java. В `light-faces-26.3.bin` записываются только числа в следующем порядке.

1. Число профилей в одном байте.
2. ID профиля для каждого состояния блока.
3. Матрица закрытых направлений по строкам для каждой пары «источник — приёмник». Биты 0–5 соответствуют западу, востоку, северу, югу, низу и верху.

## Версия и лицензия

До загрузки классов экспортёр сверяет обе контрольные суммы [Minecraft 26.3](https://www.minecraft.net/en-us/article/minecraft-java-edition-26-3), протокол 777.

| Файл | Контрольная сумма |
| --- | --- |
| Серверный дистрибутив, SHA-1 | `33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c` |
| Вложенный серверный JAR, SHA-256 | `a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6` |

Код в этом каталоге принадлежит Zerqon и распространяется по лицензии GPL-3.0-only. Репозиторий не содержит JAR Minecraft или декомпилированный код игры. Официальные файлы игры нужно получить отдельно на условиях правообладателя.
