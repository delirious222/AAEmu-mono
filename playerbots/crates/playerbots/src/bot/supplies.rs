//! Potion restocking: when the bot runs low on health potions, ask the market for some.
//!
//! Supplies go through the market rather than a shop: the market duty already buys goods from
//! other bots through [`Need`]s (the fishing lures and guild recovery orders do the same); this
//! module only decides *what* to ask for: the cheapest tradable health potion the world knows at
//! or below the bot's level, up to the reserve [`inventory::POTION_RESERVE`], capped by the money
//! the bot has and by the bag room left. (Vendor buys do exist — `CSBuyItemsPacket`, which the
//! gear, crafting and farming goals and the mount feature use — but a potion reserve is a market
//! matter.) The pure parts (`plan`, `cheapest_health_potion`) are tested directly.

use aa_world::uses::ItemRecovery;
use aa_world::ItemFacts;

use super::ctx::Ctx;
use super::inventory;
use super::market::ads::Need;

/// How much of the reserve the bot buys in one ask, at most.
const MAX_ASK: u32 = 3;

/// How many potions to buy: the missing reserve, capped by the money and by `MAX_ASK`.
/// `None` when the reserve is already met or the bot cannot afford one.
pub fn plan(money: i64, have: u32, price: u32, free_slots: Option<usize>) -> Option<u32> {
    if price == 0 || have >= inventory::POTION_RESERVE {
        return None;
    }
    if let Some(free) = free_slots {
        if free == 0 {
            return None;
        }
    }
    let missing = inventory::POTION_RESERVE - have;
    let affordable = money.max(0) as u64 / u64::from(price);
    let qty = missing
        .min(MAX_ASK)
        .min(u32::try_from(affordable).unwrap_or(u32::MAX));
    (qty > 0).then_some(qty)
}

/// The cheapest tradable health potion from `facts`: `(template, price)`. Only potions the
/// world says restore health directly, sellable, priced, and at or below `max_level`.
pub fn cheapest_health_potion<'a>(
    facts: impl Iterator<Item = (u32, &'a ItemFacts)>,
    recovery: impl Fn(u32) -> ItemRecovery,
    max_level: u8,
) -> Option<(u32, u32)> {
    facts
        .filter(|(template, f)| {
            f.tradable() && f.price > 0 && f.level <= max_level && recovery(*template).health
        })
        .min_by_key(|(_, f)| f.price)
        .map(|(template, f)| (template, f.price))
}

/// The market ask for health potions, when the bot is low, has money and room, and the
/// world knows a potion it can use. `None` otherwise.
pub fn shopping(ctx: &Ctx<'_>) -> Option<Need> {
    if !ctx.cfg.behavior.potions || ctx.state.me.dead || !ctx.state.me.spawned {
        return None;
    }
    let summary = inventory::summary_of(ctx);
    if !summary.potions_low() {
        return None;
    }
    let (template, price) = cheapest_health_potion(
        ctx.world.item_table().iter(),
        |id| ctx.world.item_recovery(id),
        ctx.state.me.level,
    )?;
    let qty = plan(
        ctx.state.me.money,
        summary.health_potions,
        price,
        summary.free_slots,
    )?;
    Some(Need {
        template,
        qty,
        order_price: None,
        funding: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aa_world::ItemFacts;

    fn facts(price: u32, level: u8, sellable: bool) -> ItemFacts {
        ItemFacts {
            price,
            refund: 0,
            max_stack: 1,
            bind: 1,
            level,
            grade: 0,
            auction_cat: [0; 3],
            sellable,
            quest: false,
        }
    }

    #[test]
    fn plan_caps_at_reserve_and_money() {
        assert_eq!(plan(1_000, 1, 100, Some(5)), Some(2));
        assert_eq!(plan(150, 1, 100, Some(5)), Some(1));
        assert_eq!(plan(50, 1, 100, Some(5)), None);
        assert_eq!(plan(1_000, 3, 100, Some(5)), None);
        assert_eq!(plan(1_000, 0, 100, None), Some(3));
        assert_eq!(plan(1_000, 1, 0, Some(5)), None);
        assert_eq!(plan(1_000, 1, 100, Some(0)), None);
    }

    fn entries(table: &[(u32, ItemFacts)]) -> Vec<(u32, &ItemFacts)> {
        table.iter().map(|(id, f)| (*id, f)).collect()
    }

    #[test]
    fn cheapest_health_potion_picks_the_cheapest_sellable_health_potion() {
        let table = [
            (10u32, facts(50, 1, true)), // health, cheap
            (11, facts(30, 1, true)),    // mana only
            (12, facts(40, 99, true)),   // too high level
            (13, facts(20, 1, false)),   // not sellable
            (14, facts(60, 1, true)),    // health, dearer
        ];
        let rec = |id: u32| ItemRecovery {
            health: matches!(id, 10 | 14),
            mana: id == 11,
            health_regen: 0,
            mana_regen: 0,
        };
        assert_eq!(
            cheapest_health_potion(entries(&table).into_iter(), rec, 10),
            Some((10, 50))
        );
        assert_eq!(
            cheapest_health_potion(entries(&table).into_iter(), rec, 0),
            None
        );
    }
}
