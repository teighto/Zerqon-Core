//! Protocol 777 command nodes and completions share the same grammar. The
//! caller supplies the visible root names, including registered plugin commands.
use zerqon_protocol::codec::{put_string, put_varint};

const MAX_MATCHES: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Parser {
    Root,
    Literal,
    Player,
    Players,
    Resource(&'static str),
    NonNegativeFloat,
    Rotation,
    Command,
    KillTarget,
    AddressOrPlayer,
    Greedy,
    Integer(i32, i32),
    Ticks,
    Duration,
    Location,
    BlockPosition,
    BlockState,
    Item,
}

struct Node<'a> {
    name: &'a str,
    parser: Parser,
    executable: bool,
    children: Vec<Node<'a>>,
}

fn arg(name: &str, parser: Parser) -> Node<'_> {
    Node {
        name,
        parser,
        executable: true,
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

    fn size(&self) -> usize {
        1 + self.children.iter().map(Node::size).sum::<usize>()
    }

    fn write(&self, out: &mut Vec<u8>, index: usize) -> usize {
        use Parser::*;
        let kind = match self.parser {
            Root => 0,
            Literal => 1,
            _ => 2,
        };
        let ask = matches!(
            self.parser,
            Player | Players | Command | KillTarget | AddressOrPlayer
        );
        out.push(kind | (u8::from(self.executable) << 2) | (u8::from(ask) << 4));
        put_varint(self.children.len() as i32, out);
        let mut next = index + 1;
        for child in &self.children {
            put_varint(next as i32, out);
            next += child.size();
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
            Greedy | Command | KillTarget | AddressOrPlayer => out.extend_from_slice(&[5, 2]),
            Player => out.extend_from_slice(&[6, 3]), // single entity, players only
            Players => out.extend_from_slice(&[6, 2]),
            Resource(registry) => {
                out.push(46);
                put_string(registry, out);
            }
            NonNegativeFloat => {
                out.extend_from_slice(&[1, 1]);
                out.extend_from_slice(&0.0_f32.to_be_bytes());
            }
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
            child_index = child.write(out, child_index);
        }
        child_index
    }
}

fn mobs() -> impl Iterator<Item = (&'static str, &'static str)> {
    zerqon_entities::MobKind::ALL
        .into_iter()
        .map(zerqon_entities::MobKind::identifier)
        .chain(["minecraft:tnt"])
        .map(|name| (name.trim_start_matches("minecraft:"), name))
}

fn command(name: &str, level: u8) -> Node<'_> {
    use Parser::*;
    let node = literal(name);
    let player = || arg("player", Player);
    match name {
        "help" | "?" => node.optional([arg("command", Command)]),
        "gamemode" => node.required(
            ["creative", "survival", "0", "1"].map(|mode| literal(mode).optional([player()])),
        ),
        "defaultgamemode" => node.required(["survival", "creative"].map(literal)),
        "clear" => node.optional([player()]),
        "spawnpoint" => {
            node.optional([arg("targets", Players).optional([arg("position", BlockPosition)])])
        }
        "setworldspawn" => {
            node.optional([arg("position", BlockPosition).optional([arg("yaw", Greedy)])])
        }
        "gamerule" => {
            let mut rules = vec![];
            for key in [
                "advance_time",
                "advance_weather",
                "spawn_mobs",
                "natural_health_regeneration",
                "fire_damage",
                "fall_damage",
                "drowning_damage",
                "freeze_damage",
                "pvp",
                "allow_entering_nether_using_portals",
                "log_admin_commands",
            ] {
                rules.push(literal(key).optional([literal("true"), literal("false")]));
            }
            for key in [
                "players_sleeping_percentage",
                "players_nether_portal_default_delay",
                "players_nether_portal_creative_delay",
            ] {
                rules.push(literal(key).optional([arg(
                    "value",
                    Integer(
                        0,
                        if key == "players_sleeping_percentage" {
                            10000
                        } else {
                            72000
                        },
                    ),
                )]));
            }
            node.required(rules)
        }
        "difficulty" => node.optional(["peaceful", "easy", "normal", "hard"].map(literal)),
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
            node.optional([literal("help"), profiler])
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
        "damage" => node.required([player().required([arg("amount", NonNegativeFloat)
            .optional([arg("damageType", Resource("minecraft:damage_type"))])])]),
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
        "rotate" => node.required([player().required([arg("rotation", Rotation)])]),
        "swing" => node.required([
            arg("targets", Players).optional([literal("mainhand"), literal("offhand")])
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
        "particle" => node.required([arg("particle", Greedy)]),
        "tp" | "teleport" => node.required([
            arg("location", Location),
            player().optional([arg("target", Player), arg("location", Location)]),
        ]),
        "give" => node.required([
            player().required([arg("item", Item).optional([arg("count", Integer(1, 4096))])])
        ]),
        "givebook" => node.required([player().required([arg("enchantments", Greedy)])]),
        "op" | "deop" | "pardon" => node.required([player()]),
        "ban" | "kick" => node.required([player().optional([arg("reason", Greedy)])]),
        "ban-ip" => node.required([arg("addressOrPlayer", AddressOrPlayer)]),
        "pardon-ip" => node.required([arg("address", Greedy)]),
        "banlist" => node.optional(["players", "ips"].map(literal)),
        "kill" => node.optional([arg("target", KillTarget)]),
        "msg" | "w" | "tell" => node.required([player().required([arg("message", Greedy)])]),
        "say" | "me" => node.required([arg("message", Greedy)]),
        "setblock" => {
            node.required([arg("position", BlockPosition).required([arg("block", BlockState)])])
        }
        "fill" => node.required([arg("from", BlockPosition)
            .required([arg("to", BlockPosition).required([arg("block", BlockState)])])]),
        "summon" => node.required(mobs().flat_map(|(mob, namespaced)| {
            [mob, namespaced].map(|id| literal(id).optional([arg("location", Location)]))
        })),
        "version" | "list" | "tps" | "tpsbar" | "plugins" | "seed" | "save-all" | "stop" => node,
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
            _ if self.name == "summon" => "<entity> [<location>]".into(),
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
pub(crate) fn help_lines(names: &[String], level: u8, path: &[String]) -> Vec<String> {
    let Some((root, args)) = path.split_first() else {
        return names
            .iter()
            .filter(|name| name.as_str() != "?")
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

pub(super) fn tree(names: &[&str], level: u8) -> Vec<u8> {
    let root = arg("", Parser::Root).required(names.iter().map(|name| command(name, level)));
    let mut out = vec![16];
    put_varint(root.size() as i32, &mut out);
    root.write(&mut out, 0);
    put_varint(0, &mut out);
    out
}

fn starts_with(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|part| part.eq_ignore_ascii_case(prefix))
}

fn candidates(
    before: &str,
    prefix: &str,
    names: &[String],
    level: u8,
    players: impl FnOnce(&str, usize) -> Vec<String>,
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
    let mut words = before.split_whitespace();
    let Some(name) = words.next() else {
        return visible_commands();
    };
    let Some(name) = names
        .iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(name))
    else {
        return Vec::new();
    };
    let tree = command(name, level);
    let mut current = &tree;
    for word in words {
        let Some(next) = current.children.iter().find(|node| match node.parser {
            Literal => node.name.eq_ignore_ascii_case(word),
            Player | Players => {
                matches!(word, "@s" | "@p" | "@r" | "@a")
                    || word.len() <= 16
                        && word.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            }
            Resource(_) => true,
            Integer(min, max) => word
                .parse::<i32>()
                .is_ok_and(|value| (min..=max).contains(&value)),
            // The client handles native coordinates, block states and item registries.
            _ => false,
        }) else {
            return Vec::new();
        };
        current = next;
    }

    let mut options = Vec::new();
    let mut include_players = false;
    for child in &current.children {
        match child.parser {
            Command => return visible_commands(),
            Literal if starts_with(child.name, prefix) => options.push(child.name.to_owned()),
            KillTarget => {
                include_players = true;
                let selectors = std::iter::once("@e".to_owned())
                    .chain(mobs().map(|(name, _)| format!("@e[type={name}]")));
                options.extend(selectors.filter(|value| starts_with(value, prefix)));
            }
            Players => {
                include_players = true;
                options.extend(
                    ["@a", "@p", "@r", "@s"]
                        .into_iter()
                        .filter(|s| starts_with(s, prefix))
                        .map(str::to_owned),
                );
            }
            Player | AddressOrPlayer => include_players = true,
            _ => {}
        }
    }
    if include_players {
        options.extend(players(prefix, MAX_MATCHES.saturating_sub(options.len())));
    }
    options
}

pub(crate) fn suggestions(
    id: i32,
    input: &str,
    names: &[String],
    level: u8,
    players: impl FnOnce(&str, usize) -> Vec<String>,
) -> Vec<u8> {
    let command = input.strip_prefix('/').unwrap_or(input);
    let (before, prefix) = command
        .rsplit_once(char::is_whitespace)
        .unwrap_or(("", command));
    let mut values = candidates(before, prefix, names, level, players);
    values.truncate(MAX_MATCHES);
    values.sort_by_cached_key(|s| s.to_ascii_lowercase());
    // Brigadier offsets refer to the Java UTF-16 string, including a leading slash.
    let start = input[..input.len() - prefix.len()].encode_utf16().count();
    let mut out = vec![15];
    for field in [
        id,
        start as i32,
        prefix.encode_utf16().count() as i32,
        values.len() as i32,
    ] {
        put_varint(field, &mut out);
    }
    for text in values {
        put_string(&text, &mut out);
        out.push(0); // No tooltip.
    }
    out
}
