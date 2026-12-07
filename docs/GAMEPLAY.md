# Zerqon 0.0.1 development build

## Русский

На Windows запустите `zerqon-<версия>-windows-x86_64.exe`: он спросит папку установки, распакует библиотеки и создаст ярлык. На Linux выполните `chmod +x zerqon && ./zerqon` в папке сервера. Первый запуск в консоли спрашивает согласие с Minecraft EULA, порт, доступ по сети и офлайн-аккаунты. Подготовка игровых данных выполняется автоматически; при необходимости загрузится Java 25.

Подключение с этого же компьютера: Minecraft Java 26.3, адрес `localhost:25565`. Порт и адрес меняются в `server.properties`, потоки и ограничения памяти — в `server.settings`. По умолчанию создаётся обычный мир и включён Creative. Старые миры и настройки сохраняются.

В консоли выдайте себе права: `op ИмяИгрока`. В игре доступны `/gamemode survival`, `/gamemode creative`, `/give ИмяИгрока minecraft:stone 64`, `/tp`, `/fill`, `/setblock`, `/summon`, `/kill`, `/time`, `/weather`, `/tps`, `/tpsbar` и `/spark`. Администрирование: `/op`, `/deop`, `/kick`, `/ban`, `/ban-ip`, `/pardon`, `/whitelist`, `/save-all`. Список команд — `/help`. Для остановки введите `stop` в консоли.

Можно строить, добывать блоки, пользоваться дверями, верстаком, одинарными и двойными сундуками, бочками, печами, плавильными печами и коптильнями. Shift, клавиши хотбара и выбрасывание вещей работают в окнах. Содержимое сундука обновляется у всех открывших его игроков. При ломании сундука вещи выпадают. Инвентарь, позиция, здоровье и режим игры сохраняются; вещи, оставленные в верстаке при сбое, возвращаются при входе.

Для проверки нагрузки заполните область TNT командой `/fill x1 y1 z1 x2 y2 z2 tnt` (до 32 768 блоков) и подожгите зажигалкой, или вызовите `/summon tnt x y z`. Убрать весь подожжённый TNT: `/kill @e[type=tnt]`.

Печи работают в чанках рядом с игроками, в том числе с закрытым окном. Топливо, сырьё и прогресс сохраняются между запусками. Опыт за переплавку зачисляется игроку при получении результата или ломании печи; сферы опыта пока не создаются.

В выживании бег, прыжки, добыча и бой расходуют насыщение, а затем сытость. Обычную еду можно съесть, удерживая правую кнопку мыши. Сытость помогает восстановить здоровье и сохраняется при выходе. С животных выпадает мясо, кожа, шерсть и перья. Его можно приготовить в печи или коптильне. Еда с особыми эффектами пока поддерживается частично.

В новых чанках обычного мира растёт трава. Из неё выпадают семена пшеницы. Вскопайте землю мотыгой и посадите семена, морковь, картофель или свёклу. Вода увлажняет грядки в пределах четырёх блоков. Растения растут под открытым небом, костная мука ускоряет рост. Ведром можно набрать и поставить источник воды или лавы. Распространение жидкости ещё не реализовано.

Обсидиановая рамка от 4×5 до 23×23 зажигается огнивом и становится порталом в Незер: в выживании нужно простоять в нём 4 секунды, в творческом режиме переход мгновенный. Портал на другой стороне ищется рядом с точкой назначения (координаты в Незере делятся на 8) и строится автоматически, если его нет. Сломанная рамка гасит портал. В Незере есть лавовое море, адские пустоши, долины душ, багровые и искажённые леса, базальтовые дельты, кварц, золото и древние обломки. Блок портала Края переносит на обсидиановую платформу у главного острова с обелисками; выходной портал в центре острова возвращает к кровати или точке спавна (дракона пока нет). Кровать вне Верхнего мира взрывается. Измерение игрока сохраняется при выходе; `/tp` к игроку в другом измерении переносит туда же.

Это сборка для игры и проверки основы ядра. Полный набор действий с предметами, редстоун и все виды мобов ещё не реализованы. Сейчас есть свиньи, коровы, овцы, куры, зомби, пауки и криперы. Мирные мобы размножаются и идут за едой в руке, враждебные появляются в темноте и нападают; крипер взрывается рядом с игроком, зомби горят на солнце. TNT и массовое редактирование пока сохраняют сундуки с содержимым; их можно сломать вручную. Импортированный сундук без записи предметов не открывается и не ломается, чтобы не выдать его за пустой. Перед обновлением сохраните копию мира: старые сборки не читают новый формат контейнеров.

## English

On Windows, run `zerqon-<version>-windows-x86_64.exe`: it asks for an install folder, unpacks the libraries and creates a shortcut. On Linux, run `chmod +x zerqon && ./zerqon` in the server folder. The first start in a terminal asks about the Minecraft EULA, the port, network access and offline accounts. Game data is prepared automatically; Java 25 is downloaded if needed.

Join with Minecraft Java 26.3 at `localhost:25565` on the same computer. Set the address and port in `server.properties`, and threads and memory limits in `server.settings`. New servers use normal terrain and Creative mode. Existing worlds and settings are preserved.

Run `op PlayerName` in the console. In game, use `/gamemode survival`, `/gamemode creative`, `/give PlayerName minecraft:stone 64`, `/tp`, `/fill`, `/setblock`, `/summon`, `/kill`, `/time`, `/weather`, `/tps`, `/tpsbar` and `/spark`. Administration: `/op`, `/deop`, `/kick`, `/ban`, `/ban-ip`, `/pardon`, `/whitelist`, `/save-all`. `/help` lists every command. Use `stop` in the console to shut down.

Building, mining, doors, workbench crafting, single and double chests, barrels, furnaces, blast furnaces and smokers are available. Menus support Shift transfers, hotbar swaps and item dropping. Container changes reach every viewer, and breaking a container drops its contents. Inventory, position, health and game mode are saved. Workbench inputs survive a crash and return to the player's inventory on login.

For load testing, fill an area with `/fill x1 y1 z1 x2 y2 z2 tnt` (up to 32,768 blocks) and light it with flint and steel, or use `/summon tnt x y z`. `/kill @e[type=tnt]` removes all primed TNT.

Furnaces keep cooking in nearby loaded chunks with their menus closed. Fuel, ingredients and progress survive restarts. Smelting experience is credited to the player when collecting output or breaking the furnace; experience orb entities are not implemented yet.

Sprinting, jumping, mining and combat use saturation and then food. Hold the use button to eat ordinary food. A well-fed player recovers health. Hunger persists across logins. Animals drop meat, leather, wool and feathers; meat can be cooked in a furnace or smoker. Foods with special effects have limited support.

Short grass in newly generated normal terrain drops wheat seeds. Till soil with a hoe to plant wheat seeds, carrots, potatoes or beetroot seeds. Water within four blocks hydrates farmland. Crops grow under open sky and bone meal speeds them up. Buckets collect and place water or lava sources. Fluid flow is unfinished.

An obsidian frame from 4×5 to 23×23 lights with flint and steel and becomes a nether portal. In Survival you stand in it for 4 seconds; in Creative the trip is instant. The matching portal is searched near the destination (Nether coordinates are divided by 8) and built automatically when none exists. Breaking the frame puts the portal out. The Nether has a lava sea, wastes, soul sand valleys, crimson and warped forests, basalt deltas, quartz, gold and ancient debris. An end portal block takes you to the obsidian platform beside the main island with its pillars; the exit portal at the island's centre returns you to your bed or the world spawn (there is no dragon yet). Beds explode outside the Overworld. A player's dimension is saved on logout, and `/tp` to a player in another dimension moves you there.

The full range of item actions, redstone and all mob types are still unfinished. Pigs, cows, sheep, chickens, zombies, spiders and creepers are available. Passive mobs breed and follow held food; hostile mobs spawn in the dark and attack, creepers explode near players and zombies burn in daylight. TNT and bulk edits currently preserve containers with stored contents; break them by hand. Imported containers without an item record cannot be opened or broken. Back up the world before upgrading: older builds cannot read the new container format.
