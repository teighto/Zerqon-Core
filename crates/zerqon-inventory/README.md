# Zerqon inventory

Minecraft 26.3 item decoding, player inventory transitions and personal 2×2 crafting in Rust. World placement, equipment rules and item entities need their own services.

`ItemCatalog::load(data_directory)` reads the prepared version identity, numeric item/component registries and the official `generated/reports/<namespace>/components/item/*.json` defaults. Reads have per-file and aggregate limits. All 1,658 default items can be transported without serializing their inherited components. Item-specific bundle and equipment behavior is detected from actual defaults.

Item stacks own an immutable `Arc<ValidatedPatch>`, so inventory transactions and count changes share component data. Counts must be 1–99 and no greater than the item's effective maximum. Empty stacks use `None`. `ItemCatalog::same_kind` compares effective components, so an explicit patch equal to an item's default does not prevent stacking.

## Supported component patches

| Components | Representation |
| --- | --- |
| `max_stack_size`, `max_damage`, `damage`, `repair_cost` | Validated integer ranges |
| `unbreakable` | Unit marker |
| `custom_name`, `item_name` | Plain NBT strings, including modified UTF-8 Unicode |
| `lore` | Up to 256 plain NBT string lines, 4096 UTF-8 bytes per line and 16 KiB for the encoded component |
| `item_model` | Validated identifier |
| `rarity`, `enchantment_glint_override` | Validated enum / boolean |
| `enchantments`, `stored_enchantments` | Up to 1024 unique registered keys, levels 1–255 |
| `custom_data` | Unnamed NBT compound, retained byte-for-byte after validation. At most 16 KiB, 32 nesting levels and 4096 nodes |
| `block_state` | Bounded string map; placement must additionally validate properties against the target block |

These are 15 of the version's 122 component types. Unsupported components, rich text compounds, nested items and removal of inherited `custom_data` are rejected. Default item components remain inherited from the official catalog. Future component implementations need typed validation and independent official-codec fixtures.

The creative client format has a byte-length prefix for each added component. Server item stacks do not. Separate encoders preserve that distinction. Parsers require complete consumption, reject duplicate/overlapping component IDs and enforce byte/count limits. Negative counts and unused bytes inside component payloads are deliberately rejected even though vanilla normalizes or ignores them.

## API

- `decode_creative_slot`, `decode_click`, `decode_carried_slot`, `decode_use_on`, `decode_player_action` consume packet **bodies**, without packet IDs or frame lengths.
- `decode_client_stack` and `decode_server_stack` expose the two stack encodings.
- `encode_*_body` functions and `encode_server_stack` produce bodies only. The caller provides the correct packet ID and framing.
- `PlayerInventory` owns 46 menu slots, cursor, selected hotbar slot, 15-bit state ID and bounded drag state.
- `creative_set` and `click` validate before committing. Errors leave all inventory state unchanged.
- `InventoryEffects` includes authoritative changed slots, cursor, state ID and explicit drops. `force_full_sync` currently requests a complete correction; client hashes never supply authoritative items.

Implemented click modes: pickup, quick move, hotbar/offhand swap, creative clone, throw, quick craft and pickup all. Generic inventory transitions conserve items across slots, cursor and returned drop effects. The legacy `click` API does not access slots 0–8; the personal crafting API below adds the grid and result. Armor rules, bundle click hooks and equipment auto-placement remain unsupported. The caller must verify player mode/permissions and pass `InventoryPolicy`; packet data is not an authority for those flags.

## Anvil

`ItemCatalog::load` resolves the prepared enchantment registry, exclusion tags, item applicability and repair ingredients. Call `register_custom_enchantments` once with the same ordered list sent to connecting clients. Inventory records store names. Reordering the list is safe. Removing a name still referenced by a saved item prevents loading that record until its definition is restored.

`MenuLayout::Anvil` owns two inputs. Use `prepare_anvil` to calculate the offer and `AnvilOffer::client_preview` to fill virtual slot 2. Use `click_anvil` with the original offer and the player's level. The caller must commit its returned debit and drops with all inventory changes. Passing no offer denies result pickup. A changed input, stale revision, insufficient levels or partial Shift-click capacity rejects the whole operation. Increment the revision with `advance_state_id` after renames. Only the displayed cost property is capped at 39. Above that threshold the preview includes a temporary price line in lore for Survival players when the component budget permits. The caller should also show the true price in the action bar.

The settings use the `[anvil]` table of `server.settings`. A limit of `-1` removes the additional configured cap, subject to the registry and wire limits. Enabling prior work charges both repair costs and grows the higher penalty on a non-rename operation. The default keeps the old value without any charge or growth. Disabling custom data retention removes only `custom_data` from the output. Other supported base-item patches stay intact. Custom definitions describe applicability, pricing, display and conflicts. Effects require separate gameplay logic.

## Personal crafting

`CraftingRecipes::from_json` compiles ordinary shaped and shapeless definitions with item tags. It reports supported and excluded recipes. The pinned vanilla corpus has 478 supported recipes for the 2×2 grid; special recipes, larger patterns, nonempty output component patches and unsupported item hooks are excluded. Output counts require positive JSON integers, even though Java's codec accepts and truncates some floating-point values.

Pass a recipe book and `CraftingRemainders` to `click_with_crafting`; use `creative_set_with_crafting` for creative slot updates and `refresh_crafting` after loading owned items. `close_crafting` returns the cursor and real grid contents to inventory, then clears the result preview. Result slot 0 is derived and must not be persisted as an owned item. The runtime saves owned items and player mode in the world database and recalculates the result after loading.

All actions compute a candidate before commit. Repeated crafting, ingredient consumption, output placement and remainders belong to the same transition. Errors leave the original slots, cursor, revision and drag unchanged, including failures in a later batch. With `allow_drops = true`, callers receive the original drop intentions and must commit them to real item entities. With drops disabled, an action that requires them is rejected atomically. The server commits overflow as persistent item entities together with the cleared grid/cursor, including during disconnect cleanup.

Dropping is disabled by default. Enable it only when the caller can commit the returned drops as real item entities together with the inventory change; discarding drop effects loses items. World placement and persistent player saves require their own transaction boundaries.

`insert_pickup` inserts a world stack with partial capacity and returns the inserted amount, remainder and any Creative overflow discard separately. It preserves the cursor, crafting grid and active drag. If no slot changes, `effects` is `None` and the inventory revision stays unchanged. `drop_selected` removes one item or the whole selected stack even while the cursor holds another item. The caller must commit the inventory and affected world item records in the same transaction. The original server sends no collect animation for a partial pickup; its remaining world stack still changes.

`decode_player_action` covers the nine 26.3 actions, including `ChangeDestroyDirection` at ordinal 1. It reads a byte direction; `decode_use_on` reads a VarInt face. Both preserve signed packed positions and reject negative sequences or trailing bytes. Directions outside 0–5 and boolean bytes other than 0/1 are deliberately rejected. Use-on hit coordinates use vanilla's tolerance around the block center, allowing values slightly outside 0–1. World height, reach, permissions and action ordering remain the caller's responsibility.

## Verification

```text
cargo test -p zerqon-inventory --locked
cargo test -p zerqon-inventory --test anvil -- --include-ignored
python scripts/test-inventory-codec.py --fixtures crates/zerqon-inventory/tests/anvil_fixtures.json
python scripts/test-inventory-codec.py --export .cache/inventory-oracle/official.json --export-default-items
cargo test -p zerqon-inventory --test official_oracle -- --ignored
python scripts/test-inventory-codec.py --fixtures .cache/inventory-rust-fixtures.json
cargo clippy -p zerqon-inventory --all-targets --locked -- -D warnings
python tools/crafting-data/generate.py --check
python tools/crafting-menu-oracle/run.py --accept-eula --check
```

The optional oracle tests require prepared official 26.3 data and Java 25. They cover every standard item plus typed component and packet fixtures in both Java→Rust and Rust→Java directions. Property tests cover Unicode encoding, truncation/malformed input, rollback and item conservation. Codec interoperability does not establish complete gameplay compatibility.

`block_actions` includes nine action and six use-on fixtures encoded by the original 26.3 server codec (server bundle SHA-1 `33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c`). They run without Java or downloaded game data. Additional tests cover packed-coordinate boundaries, malformed packets and hit-coordinate tolerance.

The crafting tests compare matching and parsing against original Java codecs and 34 menu traces captured from a private vanilla server. They include result pickup, shift, swaps, remainders, drops, closing and repeated stale revisions. Four floating-point count cases record the intentional stricter Rust input rule separately. Network tests run the actual Zerqon process through crafting, logout and restart.

## Русский

Крейт разбирает предметы Minecraft 26.3 и выполняет операции инвентаря на сервере. Все 1 658 стандартных предметов поддерживаются с их исходными компонентами из официальных данных. Изменения компонентов реализованы для 15 типов из 122, включая обычные и книжные зачарования, текстовое описание и проверяемый NBT в `custom_data`.

Наковальня хранит только два входа. Превью вычисляется заново при изменении предметов и имени. Серверный расчёт проверяет фактическую цену в уровнях, ревизию и наличие места для результата. Ограничение отображаемой цены до 39 не меняет списание. Поддерживаются объединение, ремонт материалами, зачарованные книги и переименование. Отключение `preserve-custom-data` удаляет из результата только `custom_data`. При удалении определения кастомного зачарования, которое есть в сохранённых предметах, их загрузка потребует восстановления определения.

Есть 46 слотов, курсор, hotbar, creative updates и основные режимы клика. Изменения применяются только после проверки; ошибочные действия сохраняют прежнее состояние. Клиентские хэши используются только как предсказания и не создают предметы. Компоненты разделяются через `Arc`, без глубокого копирования при каждом клике.

Личная сетка 2×2 поддерживает 478 обычных рецептов с тегами, остатками, Shift-крафтом, обменом с хотбаром и закрытием меню. Для неё используются `click_with_crafting`, `creative_set_with_crafting`, `refresh_crafting` и `close_crafting`; старый `click` сохраняет прежний доступ только к обычным слотам. Выходной слот 0 вычисляется из ингредиентов и не сохраняется как отдельный предмет. Ошибка откатывает всю операцию, включая предыдущие партии одного Shift-крафта.

`insert_pickup` возвращает количество добавленных предметов, остаток и отдельно учитывает удаление лишнего в Creative. Курсор, сетка крафта и текущее перетаскивание сохраняются. Без изменений слотов `effects` остаётся `None`, ревизия не увеличивается. `drop_selected` снимает один предмет или весь выбранный стак независимо от курсора. Вызывающий код сохраняет инвентарь и изменённые предметы мира одной транзакцией; частичный подбор в оригинале не отправляет анимацию полного подбора.

Dropping по умолчанию запрещён: вызывающий код обязан сохранить возвращённые drop effects вместе с реальными сущностями предметов. При переполнении сервер сохраняет выпавшие предметы и очищенный курсор/сетку одной транзакцией, в том числе при выходе. Специальные рецепты, оборудование и bundle hooks ещё требуют реализации. Количество результата задаётся положительным JSON-целым; четыре отличия от Java при дробных значениях зафиксированы отдельно. Проверки используют оригинальные кодеки, 34 сценария настоящего vanilla-меню и сетевой запуск Zerqon.

`decode_player_action` разбирает все девять действий 26.3, включая новое действие смены направления под номером 1. Декодеры проверяют формат пакета; высоту мира, расстояние, права и применение изменений проверяет сервер. В тестах сохранены небольшие пакеты, полученные от оригинального кодека 26.3.
