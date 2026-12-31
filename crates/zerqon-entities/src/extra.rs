//! What only some mobs have: an owner, a size, a look, goods to trade.
use super::{Mob, MobKind, random};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Everything beyond the common state. Most mobs keep it empty, and then it
/// takes no room in a saved world.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Extra {
    /// Of slimes, magma cubes and phantoms.
    #[serde(skip_serializing_if = "is_default")]
    pub size: u8,
    /// Which of the looks of its kind it has.
    #[serde(skip_serializing_if = "is_default")]
    pub variant: i32,
    /// A second look: the collar of a pet or the marks of a horse.
    #[serde(skip_serializing_if = "is_default")]
    pub mark: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<Uuid>,
    /// Who holds its lead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leash: Option<crate::leash::Leash>,
    #[serde(skip_serializing_if = "is_default")]
    pub tame: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub sitting: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub saddled: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub chested: bool,
    /// How used a horse is to being ridden.
    #[serde(skip_serializing_if = "is_default")]
    pub trust: u8,
    #[serde(skip_serializing_if = "is_default")]
    pub persistent: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub still: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub silent: bool,
    /// The name on its tag, as a JSON text component.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The greatest health, where one mob differs from its kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vigor: Option<u16>,
    /// Ticks until something of its own happens, as the next egg of a hen.
    #[serde(skip_serializing_if = "is_default")]
    pub timer: i32,
    /// What the dragon does.
    #[serde(skip_serializing_if = "is_default")]
    pub phase: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trade: Option<Box<Trade>>,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl Extra {
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

/// The trade of a villager or of a wandering trader.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Trade {
    /// The number of the biome look in the registry.
    pub home: u8,
    /// The number of the profession in the registry.
    pub craft: u8,
    pub level: u8,
    pub xp: u32,
    pub offers: Vec<Offer>,
    /// How often it filled its stock today, and when it did last.
    pub restocks: u8,
    pub restocked: u64,
    /// The workplace.
    pub site: Option<[i32; 3]>,
    pub bed: Option<[i32; 3]>,
    /// What people think of players: good deeds lower the prices.
    pub gossip: Vec<(Uuid, i16)>,
}

/// One line of the trade window. Items are kept as the server writes them to
/// disk, this crate does not look inside.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Offer {
    pub wants: String,
    pub price: u8,
    pub also: Option<String>,
    pub also_count: u8,
    pub gives: String,
    pub uses: u16,
    pub max_uses: u16,
    pub xp: u16,
    /// In thousandths.
    pub discount: u16,
    pub demand: i16,
}

impl Offer {
    /// What a player pays now, by demand and by what people say of them.
    pub fn cost(&self, reputation: i32, most: i32) -> i32 {
        let base = i32::from(self.price);
        let rate = f64::from(self.discount) / 1000.0;
        let demand = (f64::from(base) * f64::from(self.demand) * rate).floor() as i32;
        (base + demand.max(0) - (f64::from(reputation) * rate).floor() as i32).clamp(1, most.max(1))
    }
    pub fn sold_out(&self) -> bool {
        self.uses >= self.max_uses
    }
}

impl Trade {
    /// Points of experience at which each level begins.
    pub const LEVELS: [u32; 5] = [0, 10, 70, 150, 250];
    pub fn can_rise(&self) -> bool {
        (1..5).contains(&self.level) && self.xp >= Self::LEVELS[usize::from(self.level)]
    }
    pub fn reputation(&self, player: Uuid) -> i32 {
        self.gossip
            .iter()
            .find(|(who, _)| *who == player)
            .map_or(0, |(_, value)| i32::from(*value))
    }
    pub fn gossip_about(&mut self, player: Uuid, change: i16) {
        let known = self.gossip.iter().position(|(who, _)| *who == player);
        if let Some(index) = known {
            let value = &mut self.gossip[index].1;
            *value = value.saturating_add(change).clamp(-700, 125);
        } else if self.gossip.len() < 64 {
            self.gossip.push((player, change.clamp(-700, 125)));
        }
        self.gossip.retain(|(_, value)| *value != 0);
    }
    /// New goods, and what was wanted much costs more from now on.
    pub fn restock(&mut self, now: u64) {
        for offer in &mut self.offers {
            let left = i32::from(offer.max_uses) - i32::from(offer.uses);
            offer.demand =
                (i32::from(offer.demand) + i32::from(offer.uses) - left).clamp(-1000, 1000) as i16;
            offer.uses = 0;
        }
        self.restocks = self.restocks.saturating_add(1);
        self.restocked = now;
    }
}

impl Mob {
    pub fn maximum_health(&self) -> f32 {
        if let Some(vigor) = self.extra.vigor {
            return f32::from(vigor);
        }
        match self.kind {
            MobKind::Slime | MobKind::MagmaCube => {
                let size = f32::from(self.extra.size.max(1));
                size * size
            }
            MobKind::Wolf if self.extra.tame => 40.0,
            kind => kind.maximum_health(),
        }
    }

    /// Gives a new mob the look and the gear that chance has for it.
    pub(super) fn dress(&mut self, rng: &mut u64) {
        let extra = &mut self.extra;
        match self.kind {
            MobKind::Slime | MobKind::MagmaCube => extra.size = 1 << (random(rng) % 3),
            MobKind::Horse => {
                extra.variant = (random(rng) % 7) as i32;
                extra.mark = (random(rng) % 5) as i32;
            }
            MobKind::Llama | MobKind::TraderLlama => {
                extra.variant = (random(rng) % 4) as i32;
                extra.mark = 1 + (random(rng) % 3) as i32;
                if self.kind == MobKind::TraderLlama {
                    extra.timer = 47_999;
                }
            }
            MobKind::Parrot => extra.variant = (random(rng) % 5) as i32,
            MobKind::Axolotl => {
                extra.variant = if random(rng).is_multiple_of(1200) {
                    4
                } else {
                    (random(rng) % 4) as i32
                };
            }
            MobKind::TropicalFish => {
                // Shape and pattern, then the two colors.
                let shape = (random(rng) % 2) as i32;
                let pattern = (random(rng) % 6) as i32;
                let colors = (random(rng) % 256) as i32;
                extra.variant = shape | pattern << 8 | (colors & 15) << 16 | (colors >> 4) << 24;
            }
            MobKind::Salmon => {
                extra.variant = match random(rng) % 95 {
                    0..=29 => 0,
                    30..=79 => 1,
                    _ => 2,
                };
            }
            MobKind::Panda => {
                extra.variant = panda_gene(rng);
                extra.mark = panda_gene(rng);
            }
            MobKind::Goat => extra.variant = i32::from(random(rng).is_multiple_of(50)),
            MobKind::Cat => extra.variant = (random(rng) % 10) as i32,
            MobKind::Drowned if random(rng) % 100 < 6 => {
                extra.held = Some("minecraft:trident".into());
            }
            MobKind::Piglin => {
                extra.held = Some(
                    if random(rng).is_multiple_of(2) {
                        "minecraft:crossbow"
                    } else {
                        "minecraft:golden_sword"
                    }
                    .into(),
                );
            }
            MobKind::Villager | MobKind::ZombieVillager => {
                extra.trade = Some(Box::new(Trade {
                    home: 2,
                    level: 1,
                    ..Trade::default()
                }));
            }
            MobKind::WanderingTrader => {
                extra.trade = Some(Box::new(Trade {
                    level: 1,
                    ..Trade::default()
                }));
                extra.timer = 48_000;
            }
            MobKind::Chicken => extra.timer = 6000 + (random(rng) % 6000) as i32,
            _ => {}
        }
        if self.kind.horselike()
            && !matches!(self.kind, MobKind::SkeletonHorse | MobKind::ZombieHorse)
            && !matches!(self.kind, MobKind::Camel | MobKind::CamelHusk)
        {
            extra.vigor = Some(15 + (random(rng) % 8) as u16 + (random(rng) % 9) as u16);
        }
        self.health = self.maximum_health();
    }

    pub(super) fn valid_extra(&self) -> bool {
        let extra = &self.extra;
        (extra.size == 0 || self.kind.sized() && extra.size <= 127)
            && extra.phase <= 10
            && extra.vigor.is_none_or(|vigor| (1..=1024).contains(&vigor))
            && extra.name.as_ref().is_none_or(|name| name.len() <= 4096)
            && extra.held.as_ref().is_none_or(|item| item.len() <= 256)
            && extra.trade.as_ref().is_none_or(|trade| {
                trade.offers.len() <= 64 && trade.level <= 5 && trade.gossip.len() <= 64
            })
    }
}

fn panda_gene(rng: &mut u64) -> i32 {
    match random(rng) % 16 {
        0 => 1,
        1 => 2,
        2 => 3,
        3..=7 => 5,
        8 | 9 => 4,
        10 => 6,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_follow_demand_and_reputation() {
        let mut offer = Offer {
            price: 20,
            max_uses: 16,
            discount: 50,
            ..Offer::default()
        };
        assert_eq!(offer.cost(0, 64), 20);
        offer.demand = 4;
        assert_eq!(offer.cost(0, 64), 24);
        assert_eq!(offer.cost(100, 64), 19);
        assert_eq!(offer.cost(-100, 64), 29);
        assert_eq!(offer.cost(100_000, 64), 1);
        assert_eq!(offer.cost(-100_000, 64), 64);
    }

    #[test]
    fn restocking_raises_the_demand_for_what_sold() {
        let mut trade = Trade {
            offers: vec![
                Offer {
                    uses: 12,
                    max_uses: 12,
                    ..Offer::default()
                },
                Offer {
                    uses: 0,
                    max_uses: 12,
                    ..Offer::default()
                },
            ],
            ..Trade::default()
        };
        trade.restock(77);
        assert_eq!(trade.offers[0].demand, 12);
        assert_eq!(trade.offers[1].demand, -12);
        assert!(trade.offers.iter().all(|offer| offer.uses == 0));
        assert_eq!((trade.restocks, trade.restocked), (1, 77));
    }

    #[test]
    fn levels_rise_with_experience() {
        let mut trade = Trade {
            level: 1,
            xp: 9,
            ..Trade::default()
        };
        assert!(!trade.can_rise());
        trade.xp = 10;
        assert!(trade.can_rise());
        trade.level = 5;
        trade.xp = 10_000;
        assert!(!trade.can_rise());
    }

    #[test]
    fn a_plain_mob_saves_nothing_extra() {
        assert!(Extra::default().is_plain());
        assert_eq!(serde_json::to_string(&Extra::default()).unwrap(), "{}");
    }
}
