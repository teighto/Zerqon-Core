# Zerqon 0.0.1 development build

## Русский

Распакуйте архив в отдельную папку. На Windows запустите `START.cmd` или `zerqon.exe`. На Linux выполните `chmod +x zerqon && ./zerqon`. При первом запуске появятся настройки и `eula.txt`: прочитайте Minecraft EULA и установите `eula=true`, если согласны. Затем запустите сервер снова. Подготовка игровых данных выполняется автоматически; при необходимости загрузится Java 25.

Подключение с этого же компьютера: Minecraft Java 26.3, адрес `localhost:25565`. Порт и адрес меняются в `server.properties`, потоки и ограничения памяти — в `server.settings`. По умолчанию создаётся обычный мир и включён Creative. Старые миры и настройки сохраняются.

В консоли выдайте себе права: `op ИмяИгрока`. В игре доступны `/gamemode survival`, `/gamemode creative`, `/give ИмяИгрока minecraft:stone 64`, `/speed 1..10`, `/tps` и `/tpsbar`. Для остановки введите `stop` в консоли.

Можно строить, добывать блоки, пользоваться дверями, верстаком, одинарными и двойными сундуками, бочками, печами, плавильными печами и коптильнями. Shift, клавиши хотбара и выбрасывание вещей работают в окнах. Содержимое сундука обновляется у всех открывших его игроков. При ломании сундука вещи выпадают. Инвентарь, позиция, здоровье и режим игры сохраняются; вещи, оставленные в верстаке при сбое, возвращаются при входе.

Для проверки нагрузки есть встроенные ZerqonEdit и ZerqonSpeed. Выделите область командами `//pos1` и `//pos2`, заполните её `//set tnt`, подожгите зажигалкой или `//ignite`. Остановить оставшийся TNT можно через `//tntcancel`. Это собственный редактор Zerqon; совместимость с Java WorldEdit ещё не готова.

Печи работают в чанках рядом с игроками, в том числе с закрытым окном. Топливо, сырьё и прогресс сохраняются между запусками. Опыт за переплавку зачисляется игроку при получении результата или ломании печи; сферы опыта пока не создаются.

В выживании бег, прыжки, добыча и бой расходуют насыщение, а затем сытость. Обычную еду можно съесть, удерживая правую кнопку мыши. Сытость помогает восстановить здоровье и сохраняется при выходе. Со взрослых свиней и коров выпадает мясо. Его можно приготовить в печи или коптильне. Еда с особыми эффектами пока поддерживается частично.

В новых чанках обычного мира растёт трава. Из неё выпадают семена пшеницы. Вскопайте землю мотыгой и посадите семена, морковь, картофель или свёклу. Вода увлажняет грядки в пределах четырёх блоков. Растения растут под открытым небом, костная мука ускоряет рост. Ведром можно набрать и поставить источник воды или лавы. Распространение жидкости ещё не реализовано.

Это сборка для игры и проверки основы ядра. Полный набор действий с предметами, редстоун и все виды мобов ещё не реализованы. Сейчас есть свиньи, коровы и зомби с базовым поведением. TNT и массовое редактирование пока сохраняют сундуки с содержимым; их можно сломать вручную. Импортированный сундук без записи предметов не открывается и не ломается, чтобы не выдать его за пустой. Перед обновлением сохраните копию мира: старые сборки не читают новый формат контейнеров.

## English

Extract the archive into its own directory. On Windows, run `START.cmd` or `zerqon.exe`. On Linux, run `chmod +x zerqon && ./zerqon`. The first start creates the settings and `eula.txt`. Read the Minecraft EULA, set `eula=true` if you agree, and start again. Game data is prepared automatically; Java 25 is downloaded if needed.

Join with Minecraft Java 26.3 at `localhost:25565` on the same computer. Set the address and port in `server.properties`, and threads and memory limits in `server.settings`. New servers use normal terrain and Creative mode. Existing worlds and settings are preserved.

Run `op PlayerName` in the console. In game, use `/gamemode survival`, `/gamemode creative`, `/give PlayerName minecraft:stone 64`, `/speed 1..10`, `/tps`, or `/tpsbar`. Use `stop` in the console to shut down.

Building, mining, doors, workbench crafting, single and double chests, barrels, furnaces, blast furnaces and smokers are available. Menus support Shift transfers, hotbar swaps and item dropping. Container changes reach every viewer, and breaking a container drops its contents. Inventory, position, health and game mode are saved. Workbench inputs survive a crash and return to the player's inventory on login.

ZerqonEdit supports `//pos1`, `//pos2`, `//set tnt`, `//ignite` and `//tntcancel` for load testing. It is Zerqon's own editor; Java WorldEdit compatibility is unfinished.

Furnaces keep cooking in nearby loaded chunks with their menus closed. Fuel, ingredients and progress survive restarts. Smelting experience is credited to the player when collecting output or breaking the furnace; experience orb entities are not implemented yet.

Sprinting, jumping, mining and combat use saturation and then food. Hold the use button to eat ordinary food. A well-fed player recovers health. Hunger persists across logins. Adult pigs and cows drop raw meat, which can be cooked in a furnace or smoker. Foods with special effects have limited support.

Short grass in newly generated normal terrain drops wheat seeds. Till soil with a hoe to plant wheat seeds, carrots, potatoes or beetroot seeds. Water within four blocks hydrates farmland. Crops grow under open sky and bone meal speeds them up. Buckets collect and place water or lava sources. Fluid flow is unfinished.

The full range of item actions, redstone and all mob types are still unfinished. Pigs, cows and zombies have basic behaviour. TNT and bulk edits currently preserve containers with stored contents; break them by hand. Imported containers without an item record cannot be opened or broken. Back up the world before upgrading: older builds cannot read the new container format.
