//! Protocol 777 command nodes and completions share the same grammar. The
//! caller supplies the visible root names, including registered plugin commands.
use zerqon_protocol::codec::{put_string, put_varint};

const MAX_MATCHES: usize = 100;

/// The name, the name before 1.21.11, the usual value and the limits of a number.
pub type GameRule = (&'static str, &'static str, i32, Option<[i32; 2]>);
#[rustfmt::skip]
pub const GAME_RULES: [GameRule; 59] = [
    ("advance_time", "doDaylightCycle", 1, None),
    ("advance_weather", "doWeatherCycle", 1, None),
    ("allow_entering_nether_using_portals", "allowEnteringNetherUsingPortals", 1, None),
    ("block_drops", "doTileDrops", 1, None),
    ("block_explosion_drop_decay", "blockExplosionDropDecay", 1, None),
    ("command_block_output", "commandBlockOutput", 1, None),
    ("command_blocks_work", "commandBlocksEnabled", 1, None),
    ("drowning_damage", "drowningDamage", 1, None),
    ("elytra_movement_check", "elytraMovementCheck", 1, None),
    ("ender_pearls_vanish_on_death", "enderPearlsVanishOnDeath", 1, None),
    ("entity_drops", "doEntityDrops", 1, None),
    ("fall_damage", "fallDamage", 1, None),
    ("fire_damage", "fireDamage", 1, None),
    ("fire_spread_radius_around_player", "fireSpreadRadiusAroundPlayer", 128, Some([-1, i32::MAX])),
    ("forgive_dead_players", "forgiveDeadPlayers", 1, None),
    ("freeze_damage", "freezeDamage", 1, None),
    ("global_sound_events", "globalSoundEvents", 1, None),
    ("immediate_respawn", "doImmediateRespawn", 0, None),
    ("keep_inventory", "keepInventory", 0, None),
    ("lava_source_conversion", "lavaSourceConversion", 0, None),
    ("limited_crafting", "doLimitedCrafting", 0, None),
    ("locator_bar", "locatorBar", 1, None),
    ("log_admin_commands", "logAdminCommands", 1, None),
    ("max_block_modifications", "commandModificationBlockLimit", 32768, Some([1, i32::MAX])),
    ("max_command_forks", "maxCommandForkCount", 65536, Some([0, i32::MAX])),
    ("max_command_sequence_length", "maxCommandChainLength", 65536, Some([0, i32::MAX])),
    ("max_entity_cramming", "maxEntityCramming", 24, Some([0, i32::MAX])),
    ("max_minecart_speed", "minecartMaxSpeed", 8, Some([1, 1000])),
    ("max_snow_accumulation_height", "snowAccumulationHeight", 1, Some([0, 8])),
    ("mob_drops", "doMobLoot", 1, None),
    ("mob_explosion_drop_decay", "mobExplosionDropDecay", 1, None),
    ("mob_griefing", "mobGriefing", 1, None),
    ("natural_health_regeneration", "naturalRegeneration", 1, None),
    ("player_movement_check", "playerMovementCheck", 1, None),
    ("players_nether_portal_creative_delay", "playersNetherPortalCreativeDelay", 0, Some([0, i32::MAX])),
    ("players_nether_portal_default_delay", "playersNetherPortalDefaultDelay", 80, Some([0, i32::MAX])),
    ("players_sleeping_percentage", "playersSleepingPercentage", 100, Some([0, i32::MAX])),
    ("projectiles_can_break_blocks", "projectilesCanBreakBlocks", 1, None),
    ("pvp", "pvp", 1, None),
    ("raids", "raids", 1, None),
    ("random_tick_speed", "randomTickSpeed", 3, Some([0, i32::MAX])),
    ("reduced_debug_info", "reducedDebugInfo", 0, None),
    ("respawn_radius", "spawnRadius", 10, Some([0, i32::MAX])),
    ("send_command_feedback", "sendCommandFeedback", 1, None),
    ("show_advancement_messages", "announceAdvancements", 1, None),
    ("show_death_messages", "showDeathMessages", 1, None),
    ("spawn_mobs", "doMobSpawning", 1, None),
    ("spawn_monsters", "spawnMonsters", 1, None),
    ("spawn_patrols", "doPatrolSpawning", 1, None),
    ("spawn_phantoms", "doInsomnia", 1, None),
    ("spawn_wandering_traders", "doTraderSpawning", 1, None),
    ("spawn_wardens", "doWardenSpawning", 1, None),
    ("spawner_blocks_work", "spawnerBlocksEnabled", 1, None),
    ("spectators_generate_chunks", "spectatorsGenerateChunks", 1, None),
    ("spread_vines", "doVinesSpread", 1, None),
    ("tnt_explodes", "tntExplodes", 1, None),
    ("tnt_explosion_drop_decay", "tntExplosionDropDecay", 0, None),
    ("universal_anger", "universalAnger", 0, None),
    ("water_source_conversion", "waterSourceConversion", 1, None),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Parser {
    Root,
    Literal,
    Player,
    Players,
    Resource(&'static str),
    /// One entry of a registry that clients know.
    Element(&'static str),
    /// The same or a tag.
    Tagged(&'static str),
    /// A structure and, if asked for, a tag of them.
    Structure(bool),
    Pool,
    Template,
    Feature,
    NonNegativeFloat,
    /// From 0 to 1.
    Unit,
    Decimal,
    Rotation,
    Command,
    AddressOrPlayer,
    Greedy,
    Integer(i32, i32),
    Ticks,
    Duration,
    Location,
    BlockPosition,
    BlockState,
    Item,
    Entity,
    Entities,
    Holder,
    Holders,
    Objective,
    Team,
    BossBar,
    Function,
    LootTable,
    Advancement,
    Recipe,
    Word,
    /// A parser that needs no options.
    Plain(i32),
}

impl Parser {
    /// How many words of the input it takes.
    fn width(self) -> usize {
        match self {
            Self::Location | Self::BlockPosition | Self::Plain(10) => 3,
            Self::Rotation | Self::Plain(VEC2 | COLUMN) => 2,
            _ => 1,
        }
    }
}

const BOOL: Parser = Parser::Plain(0);
const ANY_INTEGER: Parser = Parser::Integer(i32::MIN, i32::MAX);
const VEC2: i32 = 11;
const COLUMN: i32 = 9;
const DOUBLE: Parser = Parser::Decimal;
const BLOCK_TEST: Parser = Parser::Plain(13);
const ITEM_TEST: Parser = Parser::Plain(15);
const COMPOUND: Parser = Parser::Plain(21);
const NBT: Parser = Parser::Plain(22);
const NBT_PATH: Parser = Parser::Plain(23);
const SLOT: Parser = Parser::Plain(34);
const SLOTS: Parser = Parser::Plain(35);
const TEAM_COLOR: Parser = Parser::Plain(16);
const CRITERION: Parser = Parser::Plain(25);
const OPERATION: Parser = Parser::Plain(26);
const DISPLAY_SLOT: Parser = Parser::Plain(30);
const AXES: Parser = Parser::Plain(32);
const IDENTIFIER: Parser = Parser::Plain(36);
const ANCHOR: Parser = Parser::Plain(38);
const RANGE: Parser = Parser::Plain(39);
const FLOAT_RANGE: Parser = Parser::Plain(40);
const DIMENSION: Parser = Parser::Plain(41);
const HEIGHTMAP: Parser = Parser::Plain(51);

/// Where the input goes on instead of below the node itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Redirect {
    /// Any command, as after `/execute run`.
    Root,
    /// The start of `/execute`.
    Execute,
}

#[derive(Clone)]
struct Node<'a> {
    name: &'a str,
    parser: Parser,
    executable: bool,
    redirect: Option<Redirect>,
    children: Vec<Node<'a>>,
}

fn arg(name: &str, parser: Parser) -> Node<'_> {
    Node {
        name,
        parser,
        executable: true,
        redirect: None,
        children: Vec::new(),
    }
}

fn literal(name: &str) -> Node<'_> {
    arg(name, Parser::Literal)
}

impl<'a> Node<'a> {
    fn required(mut self, children: impl IntoIterator<Item = Self>) -> Self {
        self.children.extend(children);
        self.executable = false;
        self
    }

    fn optional(mut self, children: impl IntoIterator<Item = Self>) -> Self {
        self.children.extend(children);
        self
    }

    /// The words of another command follow.
    fn to(mut self, target: Redirect) -> Self {
        self.redirect = Some(target);
        self.executable = false;
        self
    }

    fn size(&self) -> usize {
        1 + self.children.iter().map(Node::size).sum::<usize>()
    }

    fn write(&self, out: &mut Vec<u8>, index: usize, execute: usize) -> usize {
        use Parser::*;
        let kind = match self.parser {
            Root => 0,
            Literal => 1,
            _ => 2,
        };
        let ask = matches!(
            self.parser,
            Player
                | Players
                | Command
                | AddressOrPlayer
                | Holder
                | Holders
                | Objective
                | Team
                | BossBar
                | Function
                | LootTable
                | Advancement
                | Recipe
                | Structure(_)
                | Pool
                | Template
                | Feature
        );
        out.push(
            kind | (u8::from(self.executable) << 2)
                | (u8::from(self.redirect.is_some()) << 3)
                | (u8::from(ask) << 4),
        );
        put_varint(self.children.len() as i32, out);
        let mut next = index + 1;
        for child in &self.children {
            put_varint(next as i32, out);
            next += child.size();
        }
        match self.redirect {
            Some(Redirect::Root) => put_varint(0, out),
            Some(Redirect::Execute) => put_varint(execute as i32, out),
            None => {}
        }
        if self.parser != Root {
            put_string(self.name, out);
        }
        // IDs from minecraft:command_argument_type in the generated 26.3 report.
        match self.parser {
            Root | Literal => {}
            Integer(min, max) => {
                out.extend_from_slice(&[3, 3]);
                out.extend_from_slice(&min.to_be_bytes());
                out.extend_from_slice(&max.to_be_bytes());
            }
            Ticks => {
                out.extend_from_slice(&[4, 1]);
                out.extend_from_slice(&0_i64.to_be_bytes());
            }
            // Greedy strings also accept punctuation in /help ? and IPv6 addresses.
            Greedy | Command | AddressOrPlayer => out.extend_from_slice(&[5, 2]),
            Player => out.extend_from_slice(&[6, 3]), // single entity, players only
            Players => out.extend_from_slice(&[6, 2]),
            Entity => out.extend_from_slice(&[6, 1]),
            Entities => out.extend_from_slice(&[6, 0]),
            Holder => out.extend_from_slice(&[31, 0]),
            Holders => out.extend_from_slice(&[31, 1]),
            Objective => out.push(24),
            Team => out.push(33),
            BossBar => out.push(36),
            Function => out.push(37),
            LootTable => out.push(52),
            Advancement => {
                out.push(47);
                put_string("minecraft:advancement", out);
            }
            Recipe => {
                out.push(47);
                put_string("minecraft:recipe", out);
            }
            Word => out.extend_from_slice(&[5, 0]),
            Unit => {
                out.extend_from_slice(&[1, 3]);
                out.extend_from_slice(&0.0_f32.to_be_bytes());
                out.extend_from_slice(&1.0_f32.to_be_bytes());
            }
            Plain(id) => put_varint(id, out),
            Resource(registry) => {
                out.push(46);
                put_string(registry, out);
            }
            Element(registry) => {
                out.push(46);
                put_string(registry, out);
            }
            Tagged(registry) => {
                out.push(44);
                put_string(registry, out);
            }
            Structure(tags) => {
                out.push(if tags { 45 } else { 47 });
                put_string("minecraft:worldgen/structure", out);
            }
            Pool => {
                out.push(47);
                put_string("minecraft:worldgen/template_pool", out);
            }
            Template => out.push(36),
            Feature => out.push(59),
            NonNegativeFloat => {
                out.extend_from_slice(&[1, 1]);
                out.extend_from_slice(&0.0_f32.to_be_bytes());
            }
            // A double without limits.
            Decimal => out.extend_from_slice(&[2, 0]),
            Rotation => out.push(29),
            BlockPosition => out.push(8),
            Location => out.push(10),
            BlockState => out.push(12),
            Item => out.push(14),
            Duration => {
                out.push(43);
                out.extend_from_slice(&1_i32.to_be_bytes());
            }
        }
        if ask {
            put_string("minecraft:ask_server", out);
        }
        let mut child_index = index + 1;
        for child in &self.children {
            child_index = child.write(out, child_index, execute);
        }
        child_index
    }
}

fn mobs() -> impl Iterator<Item = (&'static str, &'static str)> {
    zerqon_entities::MobKind::ALL
        .into_iter()
        .map(zerqon_entities::MobKind::identifier)
        .chain(["minecraft:tnt"])
        .chain(zerqon_entities::VEHICLES)
        .chain(zerqon_entities::PROPS)
        .map(|name| (name.trim_start_matches("minecraft:"), name))
}

fn command(name: &str, level: u8) -> Node<'_> {
    use Parser::*;
    let node = literal(name);
    let player = || arg("player", Player);
    match name {
        "help" | "?" => node.optional([arg("command", Command)]),
        "gamemode" => node.required(
            [
                "survival",
                "creative",
                "adventure",
                "spectator",
                "0",
                "1",
                "2",
                "3",
            ]
            .map(|mode| literal(mode).optional([arg("targets", Players)])),
        ),
        "defaultgamemode" => {
            node.required(["survival", "creative", "adventure", "spectator"].map(literal))
        }
        "clear" => node.optional([arg("targets", Players)
            .optional([arg("item", Plain(15)).optional([arg("maxCount", Integer(0, i32::MAX))])])]),
        "spawnpoint" => {
            node.optional([arg("targets", Players).optional([arg("position", BlockPosition)])])
        }
        "setworldspawn" => {
            node.optional([arg("position", BlockPosition).optional([arg("yaw", Greedy)])])
        }
        "gamerule" => node.required(GAME_RULES.iter().map(|&(name, _, _, limits)| {
            let rule = literal(name);
            match limits {
                None => rule.optional([literal("true"), literal("false")]),
                Some([min, max]) => rule.optional([arg("value", Integer(min, max))]),
            }
        })),
        "difficulty" => node.optional(["peaceful", "easy", "normal", "hard"].map(literal)),
        "worldborder" => {
            let value = || arg("value", NonNegativeFloat);
            let whole = || arg("value", Integer(0, i32::MAX));
            let seconds = || arg("seconds", Integer(0, i32::MAX));
            node.required([
                literal("get"),
                literal("set").required([arg("blocks", NonNegativeFloat).optional([seconds()])]),
                literal("add").required([arg("blocks", Decimal).optional([seconds()])]),
                literal("center").required([arg("x", Decimal).required([arg("z", Decimal)])]),
                literal("damage").required([
                    literal("amount").required([value()]),
                    literal("buffer").required([value()]),
                ]),
                literal("warning").required([
                    literal("distance").required([whole()]),
                    literal("time").required([whole()]),
                ]),
            ])
        }
        "weather" => node.required(
            ["clear", "rain", "thunder"]
                .map(|kind| literal(kind).optional([arg("duration", Duration)])),
        ),
        "time" => {
            let query = literal("query").required(["daytime", "day", "gametime"].map(literal));
            let mut time = node.required([query]);
            if level >= 2 {
                let mut set =
                    literal("set").required(["day", "noon", "night", "midnight"].map(literal));
                set.children.push(arg("ticks", Ticks));
                time.children.push(set);
                time.children
                    .push(literal("add").required([arg("ticks", Ticks)]));
            }
            time
        }
        "spark" => {
            let mut profiler = literal("profiler").optional([literal("status"), literal("help")]);
            if level >= 4 {
                let timeout = literal("--timeout").required([arg("seconds", Integer(1, 60))]);
                profiler.children.push(literal("start").optional([timeout]));
                profiler.children.push(literal("stop"));
            }
            let mut children = vec![
                literal("help"),
                literal("tps"),
                literal("ping").optional([player()]),
                profiler,
            ];
            if level > 0 {
                children.push(literal("health"));
                children.push(
                    literal("tickmonitor").optional([
                        literal("--threshold").required([arg("percent", Integer(1, 100_000))]),
                        literal("--threshold-tick")
                            .required([arg("milliseconds", Integer(1, 100_000))]),
                    ]),
                );
            }
            node.optional(children)
        }
        "whitelist" => node.required([
            literal("on"),
            literal("off"),
            literal("list"),
            literal("reload"),
            literal("add").required([player()]),
            literal("remove").required([player()]),
        ]),
        "xp" | "experience" => {
            let units = || [literal("levels"), literal("points")];
            node.required([
                literal("add").required([arg("targets", Players).required([arg(
                    "amount",
                    Integer(i32::MIN, i32::MAX),
                )
                .optional(units())])]),
                literal("set").required([arg("targets", Players).required([arg(
                    "amount",
                    Integer(0, i32::MAX),
                )
                .optional(units())])]),
                literal("query").required([player().required(units())]),
            ])
        }
        "effect" => {
            let effect = || arg("effect", Resource("minecraft:mob_effect"));
            let amp =
                || arg("amplifier", Integer(0, 255)).optional([literal("true"), literal("false")]);
            node.required([
                literal("clear").optional([arg("targets", Players).optional([effect()])]),
                literal("give").required([arg("targets", Players).required([effect().optional(
                    [
                        arg("seconds", Integer(1, 1_000_000)).optional([amp()]),
                        literal("infinite").optional([amp()]),
                    ],
                )])]),
            ])
        }
        "enchant" => node.required([arg("targets", Players).required([arg(
            "enchantment",
            Resource("minecraft:enchantment"),
        )
        .optional([arg("level", Integer(1, 255))])])]),
        "damage" => {
            node.required([
                arg("target", Entity).required([arg("amount", NonNegativeFloat)
                    .optional([arg("damageType", Resource("minecraft:damage_type"))])]),
            ])
        }
        "title" => node.required([arg("targets", Players).required([
            literal("clear"),
            literal("reset"),
            literal("title").required([arg("title", Greedy)]),
            literal("subtitle").required([arg("subtitle", Greedy)]),
            literal("actionbar").required([arg("text", Greedy)]),
            literal("times").required([arg("fadeIn", Integer(0, i32::MAX)).required([arg(
                "stay",
                Integer(0, i32::MAX),
            )
            .required([arg("fadeOut", Integer(0, i32::MAX))])])]),
        ])]),
        "tellraw" => node.required([arg("targets", Players).required([arg("message", Greedy)])]),
        "attribute" => {
            let id = || arg("id", Plain(36));
            let get = || literal("get").optional([arg("scale", DOUBLE)]);
            let attribute = arg("attribute", Resource("minecraft:attribute"));
            node.required([arg("target", Entity).required([attribute.required([
                get(),
                literal("base").required([
                    get(),
                    literal("reset"),
                    literal("set").required([arg("value", DOUBLE)]),
                ]),
                literal("modifier").required([
                    literal("add").required([id().required([arg("value", DOUBLE).required([
                        literal("add_value"),
                        literal("add_multiplied_base"),
                        literal("add_multiplied_total"),
                    ])])]),
                    literal("remove").required([id()]),
                    literal("value").required([
                        literal("get").required([id().optional([arg("scale", DOUBLE)])])
                    ]),
                ]),
            ])])])
        }
        "forceload" => {
            let area = || arg("from", Plain(COLUMN)).optional([arg("to", Plain(COLUMN))]);
            node.required([
                literal("add").required([area()]),
                literal("remove").required([literal("all"), area()]),
                literal("query").optional([arg("pos", Plain(COLUMN))]),
            ])
        }
        "dialog" => node.required([
            literal("show")
                .required([arg("targets", Players).required([arg("dialog", Plain(58))])]),
            literal("clear").required([arg("targets", Players)]),
        ]),
        "advancement" => {
            let one = || arg("advancement", Advancement);
            node.required(["grant", "revoke"].map(|action| {
                literal(action).required([arg("targets", Players).required([
                    literal("everything"),
                    literal("from").required([one()]),
                    literal("only").required([one().optional([arg("criterion", Greedy)])]),
                    literal("through").required([one()]),
                    literal("until").required([one()]),
                ])])
            }))
        }
        "recipe" => node.required(["give", "take"].map(|action| {
            literal(action)
                .required([arg("targets", Players).required([literal("*"), arg("recipe", Recipe)])])
        })),
        "fetchprofile" => node.required([
            literal("name").required([arg("name", Greedy)]),
            literal("id").required([arg("id", Plain(61))]),
            literal("entity").required([arg("entity", Entity)]),
        ]),
        "locate" => node.required([
            literal("biome").required([arg("biome", Tagged("minecraft:worldgen/biome"))]),
            literal("poi").required([arg("poi", Tagged("minecraft:point_of_interest_type"))]),
            literal("structure").required([arg("structure", Structure(true))]),
        ]),
        "place" => {
            let pos = || arg("pos", BlockPosition);
            let last = arg("integrity", Unit)
                .optional([arg("seed", Integer(i32::MIN, i32::MAX)).optional([literal("strict")])]);
            let turned =
                arg("rotation", Plain(50)).optional([arg("mirror", Plain(49)).optional([last])]);
            node.required([
                literal("feature").required([arg("feature", Feature).optional([pos()])]),
                literal("jigsaw").required([arg("pool", Pool).required([arg(
                    "target", IDENTIFIER,
                )
                .required([
                    arg("max_depth", Integer(1, 20)).optional([arg("position", BlockPosition)])
                ])])]),
                literal("structure")
                    .required([arg("structure", Structure(false)).optional([pos()])]),
                literal("template")
                    .required([arg("template", Template).optional([pos().optional([turned])])]),
            ])
        }
        "rotate" => node.required([arg("target", Entity).required([
            arg("rotation", Rotation),
            literal("facing").required([
                arg("facingLocation", Location),
                literal("entity").required([
                    arg("facingEntity", Entity).optional([arg("facingAnchor", ANCHOR)])
                ]),
            ]),
        ])]),
        "loot" => loot(node),
        "list" => node.optional([literal("uuids")]),
        "save-all" => node.optional([literal("flush")]),
        "ride" => node.required([arg("target", Entity).required([
            literal("mount").required([arg("vehicle", Entity)]),
            literal("dismount"),
        ])]),
        "swing" => node.optional([
            arg("targets", Entities).optional([literal("mainhand"), literal("offhand")])
        ]),
        "playsound" => node.required([arg("sound", Resource("minecraft:sound_event")).optional(
            [
                "master", "music", "record", "weather", "block", "hostile", "neutral", "player",
                "ambient", "voice",
            ]
            .map(|v| {
                literal(v)
                    .optional([arg("targets", Players).optional([arg("position", Location)
                        .optional([arg("volume", NonNegativeFloat)
                            .optional([arg("pitch", NonNegativeFloat)])])])])
            }),
        )]),
        "stopsound" => node.required([arg("targets", Players).optional(
            [
                "*", "master", "music", "record", "weather", "block", "hostile", "neutral",
                "player", "ambient", "voice",
            ]
            .map(|v| literal(v).optional([arg("sound", Resource("minecraft:sound_event"))])),
        )]),
        "particle" => {
            let modes =
                ["force", "normal"].map(|mode| literal(mode).optional([arg("viewers", Players)]));
            let count = arg("count", Integer(0, 16_384)).optional(modes);
            let speed = arg("speed", NonNegativeFloat).required([count]);
            let delta = arg("delta", Parser::Plain(10)).required([speed]);
            node.required([
                arg("name", Parser::Plain(27)).optional([arg("pos", Location).optional([delta])])
            ])
        }
        "spectate" => node.optional([arg("target", Entity).optional([arg("player", Player)])]),
        "tp" | "teleport" => {
            let facing = || {
                literal("facing").required([
                    arg("facingLocation", Location),
                    literal("entity").required([
                        arg("facingEntity", Entity).optional([arg("facingAnchor", ANCHOR)])
                    ]),
                ])
            };
            node.required([
                arg("location", Location),
                arg("destination", Entity),
                arg("targets", Entities).required([
                    arg("location", Location).optional([arg("rotation", Rotation), facing()]),
                    arg("destination", Entity),
                ]),
            ])
        }
        "give" => node.required([arg("targets", Players)
            .required([arg("item", Item).optional([arg("count", Integer(1, i32::MAX))])])]),
        "givebook" => node.required([player().required([arg("enchantments", Greedy)])]),
        "op" | "deop" | "pardon" => node.required([player()]),
        "kick" => node.required([arg("targets", Players).optional([arg("reason", Greedy)])]),
        "ban" => node.required([player().optional([arg("reason", Greedy)])]),
        "ban-ip" => node.required([arg("addressOrPlayer", AddressOrPlayer)]),
        "pardon-ip" => node.required([arg("address", Greedy)]),
        "banlist" => node.optional(["players", "ips"].map(literal)),
        "kill" => node.optional([arg("targets", Entities)]),
        "msg" | "w" | "tell" => {
            node.required([arg("targets", Players).required([arg("message", Greedy)])])
        }
        "say" | "me" | "teammsg" | "tm" => node.required([arg("message", Greedy)]),
        "setblock" => node.required([arg("position", BlockPosition)
            .required([arg("block", BlockState)
                .optional(["destroy", "keep", "replace", "strict"].map(literal))])]),
        "fill" => {
            let modes = || ["destroy", "hollow", "outline", "strict"].map(literal);
            let filter = arg("filter", BLOCK_TEST).optional(modes());
            let after = modes()
                .into_iter()
                .chain([literal("keep"), literal("replace").optional([filter])]);
            node.required([arg("from", BlockPosition).required([
                arg("to", BlockPosition).required([arg("block", BlockState).optional(after)])
            ])])
        }
        "fillbiome" => {
            const BIOMES: &str = "minecraft:worldgen/biome";
            let filter = arg("filter", Tagged(BIOMES));
            let biome =
                arg("biome", Element(BIOMES)).optional([literal("replace").required([filter])]);
            node.required([
                arg("from", BlockPosition).required([arg("to", BlockPosition).required([biome])])
            ])
        }
        "clone" => {
            let modes = || ["force", "move", "normal", "strict"].map(literal);
            let target = || {
                arg("destination", BlockPosition).optional([
                    literal("replace").optional(modes()),
                    literal("masked").optional(modes()),
                    literal("filtered").required([arg("filter", BLOCK_TEST).optional(modes())]),
                ])
            };
            let corners = || {
                let to = literal("to")
                    .required([arg("targetDimension", DIMENSION).required([target()])]);
                arg("begin", BlockPosition)
                    .required([arg("end", BlockPosition).required([target(), to])])
            };
            node.required([
                corners(),
                literal("from").required([arg("sourceDimension", DIMENSION).required([corners()])]),
            ])
        }
        "spreadplayers" => {
            let targets = || arg("respectTeams", BOOL).required([arg("targets", Entities)]);
            node.required([arg("center", Plain(VEC2)).required([arg(
                "spreadDistance",
                NonNegativeFloat,
            )
            .required([arg("maxRange", NonNegativeFloat).required([
                targets(),
                literal("under").required([
                    arg("maxHeight", Integer(i32::MIN, i32::MAX)).required([targets()])
                ]),
            ])])])])
        }
        "tag" => node.required([arg("targets", Entities).required([
            literal("add").required([arg("name", Word)]),
            literal("remove").required([arg("name", Word)]),
            literal("list"),
        ])]),
        "trigger" => {
            let value = || [arg("value", Integer(i32::MIN, i32::MAX))];
            node.required([arg("objective", Objective).optional([
                literal("add").required(value()),
                literal("set").required(value()),
            ])])
        }
        "team" => team(node),
        "data" => data(node),
        "item" => item(node),
        "function" => node.required([arg("name", Function).optional([
            arg("arguments", COMPOUND),
            literal("with").required(
                sources("source", Entity).map(|with| with.last_optional(&[("path", NBT_PATH)])),
            ),
        ])]),
        "return" => node.required([
            arg("value", Integer(i32::MIN, i32::MAX)),
            literal("fail"),
            literal("run").to(Redirect::Root),
        ]),
        "schedule" => node.required([
            literal("function").required([arg("function", Function)
                .required([arg("time", Duration).optional(["append", "replace"].map(literal))])]),
            literal("clear").required([arg("function", Function)]),
        ]),
        "datapack" => node.required([
            literal("list").optional(["available", "enabled"].map(literal)),
            literal("enable").required([arg("name", Greedy)]),
            literal("disable").required([arg("name", Greedy)]),
        ]),
        "random" => {
            let range = || {
                let range = arg("range", RANGE);
                if level < 2 {
                    return range;
                }
                range.optional([arg("sequence", IDENTIFIER)])
            };
            let mut children = vec![
                literal("value").required([range()]),
                literal("roll").required([range()]),
            ];
            if level >= 2 {
                let seed = || [arg("seed", Integer(i32::MIN, i32::MAX))];
                children.push(literal("reset").required([
                    literal("*").optional(seed()),
                    arg("sequence", IDENTIFIER).optional(seed()),
                ]));
            }
            node.required(children)
        }
        "stopwatch" => {
            let id = || arg("id", IDENTIFIER);
            node.required([
                literal("create").required([id()]),
                literal("query").required([id().optional([arg("scale", DOUBLE)])]),
                literal("restart").required([id()]),
                literal("remove").required([id()]),
            ])
        }
        "transfer" => {
            node.required([arg("hostname", Word)
                .optional([arg("port", Integer(1, 65_535)).optional([arg("players", Players)])])])
        }
        "setidletimeout" => node.required([arg("minutes", Integer(0, 1_000_000))]),
        "tick" => node.required([
            literal("query"),
            literal("rate").required([arg("rate", NonNegativeFloat)]),
            literal("freeze"),
            literal("unfreeze"),
            literal("step").optional([literal("stop"), arg("time", Duration)]),
            literal("sprint").required([literal("stop"), arg("time", Duration)]),
        ]),
        "scoreboard" => scoreboard(node),
        "bossbar" => boss_bar(node),
        "execute" => execute(node),
        "summon" => node.required(
            mobs()
                .flat_map(|(mob, namespaced)| {
                    [mob, namespaced].map(|id| {
                        literal(id)
                            .optional([arg("location", Location).optional([arg("nbt", COMPOUND)])])
                    })
                })
                .chain(["item", "minecraft:item"].map(|id| {
                    literal(id)
                        .required([arg("location", Location).required([arg("nbt", COMPOUND)])])
                })),
        ),
        "version" | "ver" | "about" | "tps" | "mspt" | "tpsbar" | "plugins" | "pl" | "seed"
        | "save-off" | "save-on" | "stop" => node,
        // Plugins register names and permissions, but no argument grammar.
        _ => node.optional([arg("args", Greedy)]),
    }
}

impl Node<'_> {
    fn usage_name(&self) -> String {
        if self.parser == Parser::Literal {
            self.name.to_owned()
        } else {
            format!("<{}>", self.name)
        }
    }

    fn usage(&self) -> String {
        let word = self.usage_name();
        let tail = match self.children.as_slice() {
            [] => return word,
            [only] => only.usage(),
            _ if self.name == "summon" => "<entity> [<location>] [<nbt>]".into(),
            children => {
                let alternatives = children
                    .iter()
                    .map(Node::usage_name)
                    .collect::<Vec<_>>()
                    .join("|");
                if self.executable {
                    return format!("{word} [{alternatives}]");
                }
                format!("({alternatives})")
            }
        };
        if self.executable {
            format!("{word} [{tail}]")
        } else {
            format!("{word} {tail}")
        }
    }
}

/// One line per visible argument, built from the same nodes as the client tree.
/// Short names that Spigot users know. A plugin may register the same name.
pub(crate) const ALIASES: [&str; 5] = ["?", "ver", "about", "pl", "mspt"];

pub(crate) fn help_lines(names: &[String], level: u8, path: &[String]) -> Vec<String> {
    let Some((root, args)) = path.split_first() else {
        return names
            .iter()
            .filter(|name| !ALIASES.contains(&name.as_str()))
            .map(|name| format!("/{}", command(name, level).usage()))
            .collect();
    };
    let Some(name) = names
        .iter()
        .find(|name| name.eq_ignore_ascii_case(root.trim_start_matches('/')))
    else {
        return Vec::new();
    };
    let tree = command(name, level);
    let mut node = &tree;
    let mut prefix = format!("/{name}");
    for word in args {
        let Some(next) = node
            .children
            .iter()
            .find(|n| n.parser == Parser::Literal && n.name.eq_ignore_ascii_case(word))
            .or_else(|| node.children.iter().find(|n| n.parser != Parser::Literal))
        else {
            return Vec::new();
        };
        prefix.push(' ');
        prefix.push_str(word);
        node = next;
    }
    if node.children.is_empty() {
        return vec![prefix];
    }
    node.children
        .iter()
        .filter(|n| !n.name.starts_with("minecraft:"))
        .map(|child| format!("{prefix} {}", child.usage()))
        .collect()
}

/// `block <pos>`, `entity <target>` and `storage <id>`.
fn sources(name: &'static str, entity: Parser) -> [Node<'static>; 3] {
    [
        literal("block").required([arg(name, Parser::BlockPosition)]),
        literal("entity").required([arg(name, entity)]),
        literal("storage").required([arg(name, IDENTIFIER)]),
    ]
}

impl Node<'static> {
    /// Adds more arguments after the last one; each of them may be left out.
    fn last_optional(mut self, more: &[(&'static str, Parser)]) -> Self {
        let mut next = None;
        for (name, parser) in more.iter().rev() {
            next = Some(arg(name, *parser).optional(next));
        }
        for child in &mut self.children {
            child.children.extend(next.clone());
        }
        self
    }

    /// Adds nodes after the last argument, one of which must follow.
    fn then(mut self, more: &[Self]) -> Self {
        for child in &mut self.children {
            child.children.extend_from_slice(more);
            child.executable = false;
        }
        self
    }
}

fn data(node: Node<'_>) -> Node<'_> {
    use Parser::*;
    let from = sources("source", Entity);
    let text = [
        ("sourcePath", NBT_PATH),
        ("start", ANY_INTEGER),
        ("end", ANY_INTEGER),
    ];
    let origins = [
        literal("value").required([arg("value", NBT)]),
        literal("from").required(from.clone().map(|from| from.last_optional(&text[..1]))),
        literal("string").required(from.map(|from| from.last_optional(&text))),
    ];
    let ways = ["append", "merge", "prepend", "set"]
        .map(|way| literal(way).required(origins.clone()))
        .into_iter()
        .chain([literal("insert").required([arg("index", ANY_INTEGER).required(origins.clone())])]);
    let ways = [arg("targetPath", NBT_PATH).required(ways)];
    let target = || sources("target", Entity);
    node.required([
        literal("get").required(
            target().map(|target| target.last_optional(&[("path", NBT_PATH), ("scale", DOUBLE)])),
        ),
        literal("merge").required(target().map(|target| target.then(&[arg("nbt", COMPOUND)]))),
        literal("remove").required(target().map(|target| target.then(&[arg("path", NBT_PATH)]))),
        literal("modify").required(target().map(|target| target.then(&ways))),
    ])
}

fn item(node: Node<'_>) -> Node<'_> {
    use Parser::*;
    let places = |name, entity| {
        let [block, entity, _] = sources(name, entity);
        [block, entity]
    };
    let from = places("source", Entity).map(|from| from.then(&[arg("sourceSlot", SLOT)]));
    let ways = [
        literal("with").required([arg("item", Item).optional([arg("count", Integer(1, 99))])]),
        literal("from").required(from),
    ];
    let slot = [arg("slot", SLOT).required(ways)];
    node.required([
        literal("replace").required(places("targets", Entities).map(|target| target.then(&slot)))
    ])
}

/// Where the loot goes, then where it comes from.
fn loot(node: Node<'_>) -> Node<'_> {
    use Parser::*;
    let tools = || [arg("tool", Item), literal("mainhand"), literal("offhand")];
    let origins = [
        literal("fish").required([arg("loot_table", LootTable).required([arg(
            "pos",
            BlockPosition,
        )
        .optional(tools())])]),
        literal("loot").required([arg("loot_table", LootTable)]),
        literal("kill").required([arg("target", Entity)]),
        literal("mine").required([arg("pos", BlockPosition).optional(tools())]),
    ];
    let mut slot = arg("slot", SLOT).required(origins.clone());
    slot.children
        .push(arg("count", Integer(0, i32::MAX)).required(origins.clone()));
    node.required([
        literal("give").required([arg("players", Players).required(origins.clone())]),
        literal("insert").required([arg("targetPos", BlockPosition).required(origins.clone())]),
        literal("spawn").required([arg("targetPos", Location).required(origins)]),
        literal("replace").required([
            literal("block").required([arg("targetPos", BlockPosition).required([slot.clone()])]),
            literal("entity").required([arg("entities", Entities).required([slot])]),
        ]),
    ])
}

fn team(node: Node<'_>) -> Node<'_> {
    use Parser::*;
    let name = || arg("team", Team);
    let sides = |others, own| ["always", "never", others, own].map(literal);
    let hidden = || sides("hideForOtherTeams", "hideForOwnTeam");
    node.required([
        literal("list").optional([name()]),
        literal("add").required([arg("team", Word).optional([arg("displayName", Greedy)])]),
        literal("remove").required([name()]),
        literal("empty").required([name()]),
        literal("join").required([name().optional([arg("members", Holders)])]),
        literal("leave").required([arg("members", Holders)]),
        literal("modify").required([name().required([
            literal("displayName").required([arg("displayName", Greedy)]),
            literal("prefix").required([arg("prefix", Greedy)]),
            literal("suffix").required([arg("suffix", Greedy)]),
            literal("color").required([literal("reset"), arg("value", TEAM_COLOR)]),
            literal("friendlyFire").required([arg("allowed", BOOL)]),
            literal("seeFriendlyInvisibles").required([arg("allowed", BOOL)]),
            literal("nametagVisibility").required(hidden()),
            literal("deathMessageVisibility").required(hidden()),
            literal("collisionRule").required(sides("pushOtherTeams", "pushOwnTeam")),
        ])]),
    ])
}

fn number_format<'a>() -> [Node<'a>; 3] {
    [
        literal("blank"),
        literal("fixed").required([arg("contents", Parser::Greedy)]),
        literal("styled").required([arg("style", Parser::Greedy)]),
    ]
}

fn scoreboard(node: Node<'_>) -> Node<'_> {
    use Parser::*;
    let objective = || arg("objective", Objective);
    let targets = || arg("targets", Holders);
    let count = |least| arg("score", Integer(least, i32::MAX));
    let shown = || targets().required([objective().optional([arg("name", Greedy)])]);
    node.required([
        literal("objectives").required([
            literal("list"),
            literal("add").required([arg("objective", Word)
                .required([arg("criteria", CRITERION).optional([arg("displayName", Greedy)])])]),
            literal("remove").required([objective()]),
            literal("setdisplay").required([arg("slot", DISPLAY_SLOT).optional([objective()])]),
            literal("modify").required([objective().required([
                literal("displayname").required([arg("displayName", Greedy)]),
                literal("rendertype").required(["hearts", "integer"].map(literal)),
                literal("displayautoupdate").required([arg("value", BOOL)]),
                literal("numberformat").optional(number_format()),
            ])]),
        ]),
        literal("players").required([
            literal("list").optional([arg("target", Holder)]),
            literal("get").required([arg("target", Holder).required([objective()])]),
            literal("set")
                .required([targets().required([objective().required([count(i32::MIN)])])]),
            literal("add").required([targets().required([objective().required([count(0)])])]),
            literal("remove").required([targets().required([objective().required([count(0)])])]),
            literal("reset").required([targets().optional([objective()])]),
            literal("enable").required([targets().required([objective()])]),
            literal("operation").required([targets().required([arg(
                "targetObjective",
                Objective,
            )
            .required([arg("operation", OPERATION).required([
                arg("source", Holders).required([arg("sourceObjective", Objective)])
            ])])])]),
            literal("display").required([
                literal("name").required([shown()]),
                literal("numberformat")
                    .required([targets().required([objective().optional(number_format())])]),
            ]),
        ]),
    ])
}

pub(crate) const BAR_COLORS: [&str; 7] =
    ["pink", "blue", "red", "green", "yellow", "purple", "white"];
pub(crate) const BAR_STYLES: [&str; 5] = [
    "progress",
    "notched_6",
    "notched_10",
    "notched_12",
    "notched_20",
];

fn boss_bar(node: Node<'_>) -> Node<'_> {
    use Parser::*;
    let id = || arg("id", BossBar);
    let words = |words: &'static [&'static str]| words.iter().copied().map(literal);
    node.required([
        literal("list"),
        literal("add").required([arg("id", IDENTIFIER).required([arg("name", Greedy)])]),
        literal("remove").required([id()]),
        literal("get")
            .required([id().required(["max", "players", "value", "visible"].map(literal))]),
        literal("set").required([id().required([
            literal("name").required([arg("name", Greedy)]),
            literal("color").required(words(&BAR_COLORS)),
            literal("style").required(words(&BAR_STYLES)),
            literal("value").required([arg("value", Integer(0, i32::MAX))]),
            literal("max").required([arg("max", Integer(1, i32::MAX))]),
            literal("visible").required([arg("visible", BOOL)]),
            literal("players").optional([arg("targets", Players)]),
        ])]),
    ])
}

fn execute(node: Node<'_>) -> Node<'_> {
    use Parser::*;
    let more = |node: Node<'static>| node.to(Redirect::Execute);
    let entity = |name| arg(name, Entities);
    // A condition may also be the end of the command.
    let test = |node: Node<'static>| {
        let mut node = node.to(Redirect::Execute);
        node.executable = true;
        node
    };
    let conditions = || {
        let compare = ["<", "<=", "=", ">", ">="].map(|operation| {
            literal(operation).required([
                arg("source", Holder).required([test(arg("sourceObjective", Objective))])
            ])
        });
        let score = compare
            .into_iter()
            .chain([literal("matches").required([test(arg("range", RANGE))])]);
        [
            literal("block")
                .required([arg("pos", BlockPosition).required([test(arg("block", BLOCK_TEST))])]),
            literal("biome")
                .required([arg("pos", BlockPosition).required([test(arg("biome", Plain(36)))])]),
            literal("blocks").required([arg("start", BlockPosition).required([arg(
                "end",
                BlockPosition,
            )
            .required([arg("destination", BlockPosition)
                .required(["all", "masked"].map(literal).map(test))])])]),
            literal("data").required(
                sources("source", Entity).map(|source| source.then(&[test(arg("path", NBT_PATH))])),
            ),
            literal("function").required([test(arg("name", Function))]),
            literal("items").required(
                [
                    literal("block").required([arg("pos", BlockPosition)]),
                    literal("entity").required([entity("entities")]),
                ]
                .map(|place| {
                    let item = test(arg("item_predicate", ITEM_TEST));
                    place.then(&[arg("slots", SLOTS).required([item])])
                }),
            ),
            literal("stopwatch")
                .required([arg("id", IDENTIFIER).required([test(arg("range", FLOAT_RANGE))])]),
            literal("dimension").required([test(arg("dimension", DIMENSION))]),
            literal("entity").required([test(entity("entities"))]),
            literal("loaded").required([test(arg("pos", BlockPosition))]),
            literal("score").required([arg("target", Holder).required([arg(
                "targetObjective",
                Objective,
            )
            .required(score)])]),
        ]
    };
    let store = || {
        [
            literal("score")
                .required([arg("targets", Holders).required([more(arg("objective", Objective))])]),
            literal("bossbar")
                .required([arg("id", BossBar).required(["max", "value"].map(literal).map(more))]),
        ]
    };
    let relations = [
        "attacker",
        "controller",
        "leasher",
        "origin",
        "owner",
        "passengers",
        "target",
        "vehicle",
    ];
    let mut node = node.required([
        literal("run").to(Redirect::Root),
        literal("if").required(conditions()),
        literal("unless").required(conditions()),
        literal("as").required([more(entity("targets"))]),
        literal("at").required([more(entity("targets"))]),
        literal("align").required([more(arg("axes", AXES))]),
        literal("anchored").required([more(arg("anchor", ANCHOR))]),
        literal("in").required([more(arg("dimension", DIMENSION))]),
        literal("on").required(relations.map(literal).map(more)),
        literal("positioned").required([
            more(arg("pos", Location)),
            literal("as").required([more(entity("targets"))]),
            literal("over").required([more(arg("heightmap", HEIGHTMAP))]),
        ]),
        literal("rotated").required([
            more(arg("rot", Rotation)),
            literal("as").required([more(entity("targets"))]),
        ]),
        literal("facing").required([
            more(arg("pos", Location)),
            literal("entity").required([entity("targets").required([more(arg("anchor", ANCHOR))])]),
        ]),
        literal("store")
            .required(["result", "success"].map(|kind| literal(kind).required(store()))),
        literal("summon"),
    ]);
    if let Some(summon) = node.children.last_mut() {
        summon.executable = false;
        summon.children = mobs()
            .flat_map(|(mob, namespaced)| [mob, namespaced].map(|id| more(literal(id))))
            .collect();
    }
    node
}

pub(super) fn tree(names: &[&str], level: u8) -> Vec<u8> {
    let root = arg("", Parser::Root).required(names.iter().map(|name| command(name, level)));
    let mut out = vec![16];
    put_varint(root.size() as i32, &mut out);
    // The node that parts of /execute lead back to.
    let execute = 1 + root
        .children
        .iter()
        .take_while(|node| node.name != "execute")
        .map(Node::size)
        .sum::<usize>();
    root.write(&mut out, 0, execute);
    put_varint(0, &mut out);
    out
}

fn starts_with(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|part| part.eq_ignore_ascii_case(prefix))
}

/// Whether a part of the name begins like this.
fn has_part(value: &str, prefix: &str) -> bool {
    let later = value.match_indices(['.', '_', '/']).map(|(at, _)| at + 1);
    std::iter::once(0)
        .chain(later)
        .any(|at| starts_with(&value[at..], prefix))
}

/// `village_p` and `plains` also find `minecraft:village_plains`.
fn names_resource(value: &str, prefix: &str) -> bool {
    if value.starts_with('#') != prefix.starts_with('#') && !prefix.is_empty() {
        return false;
    }
    let bare = |text: &str| text.trim_start_matches('#').to_owned();
    let (value, prefix) = (bare(value), bare(prefix));
    if prefix.contains(':') {
        return has_part(&value, &prefix);
    }
    let (space, path) = value.split_once(':').unwrap_or(("minecraft", &value));
    has_part(space, &prefix) || space == "minecraft" && has_part(path, &prefix)
}

/// Names that only the server knows.
#[derive(Default)]
pub(crate) struct Known {
    pub players: Vec<String>,
    pub objectives: Vec<String>,
    pub teams: Vec<String>,
    pub bars: Vec<String>,
    pub functions: Vec<String>,
    pub tables: Vec<String>,
    pub advancements: Vec<String>,
    pub recipes: Vec<String>,
    pub structures: Vec<String>,
    pub structure_tags: Vec<String>,
    pub pools: Vec<String>,
    pub templates: Vec<String>,
    pub features: Vec<String>,
}

/// Splits at spaces, but keeps `@e[a = 1]` and `{"text": "a b"}` in one piece.
pub(crate) fn words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = input.trim_start();
    while !rest.is_empty() {
        let end = word_end(rest).unwrap_or_else(|| {
            // Brackets that never close are ordinary text.
            rest.find(char::is_whitespace).unwrap_or(rest.len())
        });
        words.push(rest[..end].to_owned());
        rest = rest[end..].trim_start();
    }
    words
}

fn word_end(text: &str) -> Option<usize> {
    let mut depth = 0_i32;
    let mut quote = None;
    let mut escaped = false;
    for (at, next) in text.char_indices() {
        match quote {
            Some(_) if escaped => escaped = false,
            Some(_) if next == '\\' => escaped = true,
            Some(open) if next == open => quote = None,
            Some(_) => {}
            None => match next {
                '"' | '\'' if depth > 0 => quote = Some(next),
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                _ if next.is_whitespace() && depth <= 0 => return Some(at),
                _ => {}
            },
        }
    }
    (depth <= 0 && quote.is_none()).then_some(text.len())
}

/// Collects every node that the words may lead to. `/tp Name` can name both
/// who goes and where to.
fn follow<'a>(
    root: &'a Node<'a>,
    node: &'a Node<'a>,
    words: &[String],
    ends: &mut Vec<&'a Node<'a>>,
) {
    use Parser::*;
    let Some(word) = words.first() else {
        ends.push(node);
        return;
    };
    let accepts = |node: &&Node<'_>| match node.parser {
        Literal => node.name.eq_ignore_ascii_case(word),
        Integer(min, max) => word
            .parse::<i32>()
            .is_ok_and(|value| (min..=max).contains(&value)),
        Location | BlockPosition => word.starts_with(['~', '^']) || word.parse::<f64>().is_ok(),
        Greedy | Command => false,
        _ => true,
    };
    let literal = node
        .children
        .iter()
        .filter(|child| child.parser == Literal)
        .find(accepts);
    let found: Vec<_> = match literal {
        Some(literal) => vec![literal],
        None => node
            .children
            .iter()
            .filter(|child| child.parser != Literal)
            .filter(accepts)
            .collect(),
    };
    for next in found {
        if let Some(rest) = words.get(next.parser.width()..) {
            let next = if next.redirect.is_some() { root } else { next };
            follow(root, next, rest, ends);
        }
    }
}

fn candidates(
    before: &str,
    prefix: &str,
    names: &[String],
    level: u8,
    known: &Known,
) -> Vec<String> {
    use Parser::*;
    let visible_commands = || {
        names
            .iter()
            .filter(|name| starts_with(name, prefix))
            .take(MAX_MATCHES)
            .cloned()
            .collect()
    };
    let words = words(before);
    let mut words = words.as_slice();
    let tree = loop {
        let Some((name, rest)) = words.split_first() else {
            return visible_commands();
        };
        let Some(name) = names
            .iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(name))
        else {
            return Vec::new();
        };
        // Everything after `run` is a command of its own.
        match rest.iter().position(|word| word == "run") {
            Some(run) if name == "execute" => words = &rest[run + 1..],
            _ => {
                words = rest;
                break command(name, level);
            }
        }
    };
    let mut ends = Vec::new();
    follow(&tree, &tree, words, &mut ends);

    let mut options: Vec<String> = Vec::new();
    let mut gather = |values: &[String], fits: fn(&str, &str) -> bool| {
        let fitting = values.iter().filter(|value| fits(value, prefix));
        options.extend(fitting.cloned());
    };
    let selectors = |letters: &[&str]| letters.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    for child in ends.iter().flat_map(|node| &node.children) {
        match child.parser {
            Command => return visible_commands(),
            Literal => gather(&[child.name.to_owned()], starts_with),
            Players => {
                gather(&selectors(&["@a", "@p", "@r", "@s"]), starts_with);
                gather(&known.players, starts_with);
            }
            Entity | Entities => {
                gather(
                    &selectors(&["@a", "@e", "@n", "@p", "@r", "@s"]),
                    starts_with,
                );
                gather(&known.players, starts_with);
            }
            Holder | Holders => {
                gather(
                    &selectors(&["*", "@a", "@e", "@n", "@p", "@r", "@s"]),
                    starts_with,
                );
                gather(&known.players, starts_with);
            }
            Player | AddressOrPlayer => gather(&known.players, starts_with),
            Objective => gather(&known.objectives, starts_with),
            Team => gather(&known.teams, starts_with),
            BossBar => gather(&known.bars, starts_with),
            Function => gather(&known.functions, names_resource),
            LootTable => gather(&known.tables, names_resource),
            Advancement => gather(&known.advancements, names_resource),
            Recipe => gather(&known.recipes, names_resource),
            Structure(tags) => {
                gather(&known.structures, names_resource);
                if tags {
                    gather(&known.structure_tags, names_resource);
                }
            }
            Pool => gather(&known.pools, names_resource),
            Template => gather(&known.templates, names_resource),
            Feature => gather(&known.features, names_resource),
            _ => {}
        }
    }
    options
}

pub(crate) fn suggestions(
    id: i32,
    input: &str,
    names: &[String],
    level: u8,
    known: impl FnOnce(&str) -> Known,
) -> Vec<u8> {
    let command = input.strip_prefix('/').unwrap_or(input);
    let (before, prefix) = command
        .rsplit_once(char::is_whitespace)
        .unwrap_or(("", command));
    let mut values = candidates(before, prefix, names, level, &known(prefix));
    values.sort_by_cached_key(|s| s.to_ascii_lowercase());
    values.dedup();
    values.truncate(MAX_MATCHES);
    // Brigadier offsets refer to the Java UTF-16 string, including a leading slash.
    answer(id, input, input.len() - prefix.len(), &values)
}

/// Offers `values` in place of everything after the byte `start` of the input.
pub(crate) fn answer(id: i32, input: &str, start: usize, values: &[String]) -> Vec<u8> {
    let units = |text: &str| text.encode_utf16().count() as i32;
    let mut out = vec![15];
    for field in [
        id,
        units(&input[..start]),
        units(&input[start..]),
        values.len() as i32,
    ] {
        put_varint(field, &mut out);
    }
    for text in values {
        put_string(text, &mut out);
        out.push(0); // No tooltip.
    }
    out
}

#[cfg(test)]
mod name_tests {
    use super::names_resource;

    #[test]
    fn resources_are_found_by_any_part_of_their_name() {
        for (value, prefix, found) in [
            ("minecraft:village_plains", "village_p", true),
            ("minecraft:village_plains", "plains", true),
            ("minecraft:village_plains", "lains", false),
            ("minecraft:village_plains", "minecraft:vil", true),
            ("minecraft:chests/igloo_chest", "igl", true),
            ("other:village", "vil", false),
            ("other:village", "oth", true),
            ("#minecraft:village", "#vil", true),
            ("#minecraft:village", "vil", false),
            ("minecraft:village", "#vil", false),
            ("#minecraft:village", "", true),
        ] {
            assert_eq!(names_resource(value, prefix), found, "{value} {prefix}");
        }
    }
}
