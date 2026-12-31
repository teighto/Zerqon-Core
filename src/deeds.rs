//! What players do, told by the places where it happens to whoever counts it:
//! advancements, statistics and unlocked recipes.
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;
use zerqon_inventory::ItemStack;
use zerqon_world::Dimension;

/// Enough for every player to do a lot in one tick.
const MOST: usize = 262_144;

/// An entity as conditions look at it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Being {
    /// Such as `minecraft:pig`.
    pub kind: String,
    pub baby: bool,
    /// Such as `minecraft:frog/variant` and its value.
    pub variant: Option<(&'static str, String)>,
    pub at: [f64; 3],
}

/// How somebody was hurt.
#[derive(Clone, Debug, Default)]
pub(crate) struct Blow {
    /// Such as `minecraft:arrow`.
    pub cause: String,
    /// What hit, for example the arrow, and who sent it.
    pub direct: Option<Being>,
    pub source: Option<Being>,
    pub dealt: f32,
    pub taken: f32,
    pub blocked: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum Deed {
    /// Adds to a statistic, such as `minecraft:custom` and `minecraft:jump`.
    Count(&'static str, String, i32),
    /// Something was made in a grid or at a station.
    Made(zerqon_inventory::Made),
    /// The results of a furnace were taken.
    Smelted {
        recipes: Vec<String>,
        output: ItemStack,
        count: u32,
    },
    Brewed(ItemStack),
    Enchanted {
        item: ItemStack,
        levels: u32,
    },
    Placed {
        item: ItemStack,
        at: [i32; 3],
        dimension: Dimension,
    },
    /// An item changed a block without being placed.
    UsedOn {
        item: ItemStack,
        at: [i32; 3],
        dimension: Dimension,
    },
    Mined {
        block: String,
        tool: Option<ItemStack>,
        bees: u32,
    },
    /// Eaten or drunk.
    Consumed(ItemStack),
    Filled(ItemStack),
    Bred {
        child: Being,
    },
    Tamed(Being),
    /// Something appeared because of the player.
    Summoned(Being),
    /// A zombie villager that a player healed.
    Cured {
        zombie: Being,
        villager: Being,
    },
    Traded {
        item: ItemStack,
        villager: Being,
    },
    Interacted {
        item: Option<ItemStack>,
        with: Being,
    },
    Hurt {
        victim: Being,
        blow: Blow,
    },
    Killed {
        victim: Being,
        blow: Blow,
    },
    Harmed(Blow),
    /// The player was killed, perhaps by somebody.
    Died(Option<Being>),
    Slept,
    Fished {
        rod: ItemStack,
        caught: Vec<ItemStack>,
    },
    Beacon(i32),
    Shot(ItemStack),
    /// Killed by the same arrow of a crossbow.
    Pierced {
        weapon: ItemStack,
        victims: Vec<Being>,
    },
    Landed {
        from: [f64; 3],
        to: [f64; 3],
    },
    /// A crafter nearby made something.
    Automated(zerqon_inventory::Made),
    /// Kinds of items that are new in the inventory.
    Gained(Vec<zerqon_inventory::ItemId>),
    /// The whole inventory after a change.
    Stock(Vec<ItemStack>),
    /// Once a second, for conditions about the place.
    Located,
    Entered(&'static str),
    /// Levels and ticks by name.
    Effects(std::collections::BTreeMap<String, (u8, i32)>),
    Traveled {
        from: Dimension,
        to: Dimension,
    },
    /// Came back from the Nether; this is where the way there began.
    Returned {
        from: [f64; 3],
    },
    Floated {
        from: [f64; 3],
        ticks: u64,
    },
    Unlocked(String),
    /// Such as a totem that saved the player.
    Simple {
        trigger: &'static str,
        item: Option<ItemStack>,
    },
}

#[derive(Default)]
pub(crate) struct Deeds(Mutex<Vec<(Uuid, Deed)>>);

impl Being {
    pub(crate) fn mob(mob: &zerqon_entities::Mob) -> Self {
        Self {
            kind: mob.kind.identifier().to_owned(),
            baby: mob.is_baby(),
            variant: None,
            at: mob.position,
        }
    }

    pub(crate) fn player(at: [f64; 3]) -> Self {
        Self {
            kind: "minecraft:player".to_owned(),
            at,
            ..Self::default()
        }
    }
}

impl Deeds {
    fn list(&self) -> MutexGuard<'_, Vec<(Uuid, Deed)>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn tell(&self, player: Uuid, deed: Deed) {
        let mut list = self.list();
        if list.len() < MOST {
            list.push((player, deed));
        }
    }

    pub(crate) fn count(&self, player: Uuid, name: &str, amount: i32) {
        self.tell(
            player,
            Deed::Count("minecraft:custom", format!("minecraft:{name}"), amount),
        );
    }

    pub(crate) fn take(&self) -> Vec<(Uuid, Deed)> {
        std::mem::take(&mut *self.list())
    }
}
