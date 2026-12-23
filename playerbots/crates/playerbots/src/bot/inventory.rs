//! What the bot actually carries, understood through the world's item facts.
//!
//! [`state::Bag`](super::state::Bag) is only a map of template to stack count. This module turns
//! it into the things a decision actually needs: how many bag slots are left, how many health
//! and mana potions are on hand, how much sellable stock the bag holds, and how much of it is
//! quest material. The classification comes from [`aa_world::World::item_facts`] (tradable,
//! quest, refund) and [`aa_world::World::item_recovery`] (health/mana, direct or regen), so it
//! never invents a potion from a name.
//!
//! The summary is pure: it takes the bag stacks and two lookup closures, so tests drive it with
//! stub facts. [`summary_of`] is the live path, reading the capacity from the gear memory the
//! server reported and the facts from the world.

use aa_world::uses::ItemRecovery;
use aa_world::ItemFacts;

use crate::bot::ctx::Ctx;
use crate::bot::state::Item;

/// How many health potions the bot wants on hand before it stops worrying about supplies.
pub const POTION_RESERVE: u32 = 3;
/// The share of bag slots in use at which the bag counts as full.
pub const BAG_FULL_PRESSURE: f32 = 0.9;

/// The bag, understood. All counts are stack counts except `total_items` and `sellable_value`,
/// which sum over the stacks. Categories overlap: a tradable potion counts both as a potion and
/// as sellable stock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Stacks in the bag.
    pub slots_used: usize,
    /// Slots left, when the capacity is known.
    pub free_slots: Option<usize>,
    /// Items in the bag, summing the stack counts.
    pub total_items: i64,
    /// Health potions that restore health directly.
    pub health_potions: u32,
    /// Mana potions that restore mana directly.
    pub mana_potions: u32,
    /// Health potions that restore health over time.
    pub health_regen: u32,
    /// Mana potions that restore mana over time.
    pub mana_regen: u32,
    /// Quest-item stacks.
    pub quest_items: u32,
    /// Copper worth of tradable stock at refund prices.
    pub sellable_value: i64,
    /// Tradable stacks.
    pub sellable_stacks: usize,
    /// Stacks the world says are not tradable.
    pub untradable_stacks: usize,
    /// Stacks whose template has no item facts in the world.
    pub unknown_templates: usize,
}

impl Summary {
    /// The share of the bag in use, when the capacity is known.
    pub fn pressure(&self) -> Option<f32> {
        let free = self.free_slots?;
        let total = self.slots_used + free;
        (total > 0).then(|| self.slots_used as f32 / total as f32)
    }

    /// The bot is running low on health potions.
    pub fn potions_low(&self) -> bool {
        self.health_potions < POTION_RESERVE
    }

    /// The bag is nearly full.
    pub fn bag_full(&self) -> bool {
        self.pressure().is_some_and(|p| p >= BAG_FULL_PRESSURE)
    }
}

/// Builds a summary from bag stacks, an optional slot capacity, and the world's item facts and
/// recovery lookups. Stacks with a non-positive count are skipped.
pub fn summarize<'a, 'f>(
    bag: impl IntoIterator<Item = &'a Item>,
    capacity: Option<usize>,
    facts: impl Fn(u32) -> Option<&'f ItemFacts>,
    recovery: impl Fn(u32) -> ItemRecovery,
) -> Summary {
    let mut summary = Summary::default();
    for item in bag {
        if item.count <= 0 {
            continue;
        }
        summary.slots_used += 1;
        let count = i64::from(item.count);
        summary.total_items = summary.total_items.saturating_add(count);
        let rec = recovery(item.template);
        if rec.health {
            summary.health_potions += 1;
        }
        if rec.mana {
            summary.mana_potions += 1;
        }
        if rec.health_regen > 0 {
            summary.health_regen += 1;
        }
        if rec.mana_regen > 0 {
            summary.mana_regen += 1;
        }
        match facts(item.template) {
            Some(f) => {
                if f.quest {
                    summary.quest_items += 1;
                }
                if f.tradable() {
                    summary.sellable_stacks += 1;
                    summary.sellable_value = summary
                        .sellable_value
                        .saturating_add(i64::from(f.refund).saturating_mul(count));
                } else {
                    summary.untradable_stacks += 1;
                }
            }
            None => summary.unknown_templates += 1,
        }
    }
    summary.free_slots = capacity.map(|c| c.saturating_sub(summary.slots_used));
    summary
}

/// The live summary: capacity from the gear memory the server reported, facts and recovery from
/// the world.
pub fn summary_of(ctx: &Ctx<'_>) -> Summary {
    let capacity = ctx
        .state
        .gear
        .as_ref()
        .map(|g| g.bag_slots)
        .filter(|&n| n > 0)
        .map(usize::from);
    summarize(
        ctx.state.bag.values(),
        capacity,
        |id| ctx.world.item_facts(id),
        |id| ctx.world.item_recovery(id),
    )
}


#[cfg(test)]
mod tests {
    use super::*;

    fn facts(_template_id: u32, sellable: bool, quest: bool, refund: u32) -> ItemFacts {
        ItemFacts {
            price: 0,
            refund,
            max_stack: 1,
            bind: 1,
            level: 0,
            grade: 0,
            auction_cat: [0; 3],
            sellable,
            quest,
        }
    }

    fn bag(items: &[(u32, i32)]) -> Vec<Item> {
        items
            .iter()
            .map(|&(template, count)| Item {
                id: 0,
                template,
                count,
            })
            .collect()
    }

    #[test]
    fn counts_potions_and_sellable_stock() {
        let stacks = bag(&[(10, 5), (11, 2), (12, 1), (13, 3)]);
        let facts_map: std::collections::HashMap<u32, ItemFacts> = [
            (10, facts(10, true, false, 100)),
            (11, facts(11, false, true, 0)),
            (12, facts(12, true, false, 40)),
            (13, facts(13, true, false, 10)),
        ]
        .into_iter()
        .collect();
        let summary = summarize(
            &stacks,
            Some(20),
            |id| facts_map.get(&id),
            |id| match id {
                10 => ItemRecovery {
                    health: true,
                    mana: false,
                    health_regen: 0,
                    mana_regen: 0,
                },
                12 => ItemRecovery {
                    health: false,
                    mana: true,
                    health_regen: 0,
                    mana_regen: 0,
                },
                13 => ItemRecovery {
                    health: false,
                    mana: false,
                    health_regen: 50,
                    mana_regen: 0,
                },
                _ => ItemRecovery::default(),
            },
        );
        assert_eq!(summary.slots_used, 4);
        assert_eq!(summary.free_slots, Some(16));
        assert_eq!(summary.total_items, 11);
        assert_eq!(summary.health_potions, 1);
        assert_eq!(summary.mana_potions, 1);
        assert_eq!(summary.health_regen, 1);
        assert_eq!(summary.quest_items, 1);
        // 5 x 100 + 1 x 40 + 3 x 10
        assert_eq!(summary.sellable_value, 570);
        assert_eq!(summary.sellable_stacks, 3);
        assert_eq!(summary.untradable_stacks, 1);
        assert_eq!(summary.unknown_templates, 0);
        assert!(summary.potions_low());
        assert!(!summary.bag_full());
        assert_eq!(summary.pressure(), Some(4.0 / 20.0));
    }

    #[test]
    fn unknown_templates_and_empty_counts() {
        let stacks = bag(&[(99, 4), (98, 0)]);
        let summary = summarize(&stacks, None, |_| None, |_| ItemRecovery::default());
        assert_eq!(summary.slots_used, 1);
        assert_eq!(summary.free_slots, None);
        assert_eq!(summary.unknown_templates, 1);
        assert_eq!(summary.pressure(), None);
        assert!(!summary.bag_full());
    }

    #[test]
    fn bag_full_at_ninety_percent() {
        let stacks = bag(&[(1, 1), (2, 1)]);
        let summary = summarize(&stacks, Some(2), |_| None, |_| ItemRecovery::default());
        assert_eq!(summary.free_slots, Some(0));
        assert_eq!(summary.pressure(), Some(1.0));
        assert!(summary.bag_full());
        let roomy = summarize(&stacks, Some(20), |_| None, |_| ItemRecovery::default());
        assert!(!roomy.bag_full());
    }
}
