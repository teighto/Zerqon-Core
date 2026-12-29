# Мини-SDK для Rust-плагинов

Сделаем команду `/privet`. Если её вызовет Alex, сервер ответит «Привет, Alex!».

Нужны исходники Zerqon, Python 3.11+ и Rust 1.97+ с Cargo и rustup. Для первой сборки Cargo может скачать зависимости. Открой терминал в корне исходников. В Linux замени `python` на `python3`.

```sh
rustup target add wasm32-unknown-unknown
python sdk/rust/zerqon.py new privet
python sdk/rust/zerqon.py build privet
python sdk/rust/zerqon.py install privet --server beta
```

Вместо `beta` укажи папку сервера, в которой уже есть `server.properties` и `plugins/`. Если сервер новый, сначала создай [настройки](../../docs/CONFIGURATION.md) через `--init`.

Перезапусти сервер. В консоли введи `plugins` и `privet`, в игре — `/privet`.

## Как изменить команду

Открой `privet/src/lib.rs`. В `COMMAND` записано имя команды, а в `Action::Reply` — ответ. Поменяй текст и обнови свой плагин.

```sh
python sdk/rust/zerqon.py install privet --server beta --replace
```

`install` сам запускает сборку. На сервер попадает только `beta/plugins/rust-plugins/privet.wasm`. После обновления снова перезапусти сервер.

## Другие варианты

- `create` делает то же, что и `new`. Укажи свободную папку, например `python sdk/rust/zerqon.py new my-plugin --command ping`.
- `build` печатает путь к готовому `.wasm`. Этот файл можно перенести на другой сервер Zerqon под Windows или Linux.
- Проект использует локальную [библиотеку API](../../crates/zerqon-plugin-api/). Если перенесёшь исходники плагина, проверь путь к ней в его `Cargo.toml`.
- [События, права и доступ к миру](../../docs/RUST_PLUGINS.md).
