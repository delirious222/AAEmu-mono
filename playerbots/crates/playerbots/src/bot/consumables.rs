//! Restorative potions: a bot drinks the health or mana potion it carries when a fight goes badly.
//!
//! The duty runs every brain tick but only acts in a fight: the bot is alive and in the world,
//! not trading or loading, and its health is under [`HEALTH_BELOW_PCT`] (or its mana under
//! [`MANA_BELOW_PCT`], health first). It takes the first bag item whose use skill restores that
//! pool to the user, works anywhere (no place rule, see `World::skill_needs`) and is off its
//! cooldown, and casts it on itself with `CSStartSkill` like the guild supplies do while resting.
//! The skill is held back for [`GAP_MS`] on the bot's side so one potion is not drunk twice
//! before the server answers.
//!
//! The bot drinks what it already has (loot, quest rewards, guild supplies, the GM bootstrap).
//! Where potions are bought is not part of this module.

use aa_proto::cs;

use super::ctx::Ctx;
use super::state::Item;

/// Health in percent under which a bot in a fight drinks a health potion.
pub const HEALTH_BELOW_PCT: u8 = 40;
/// Mana in percent under which a bot in a fight drinks a mana potion.
pub const MANA_BELOW_PCT: u8 = 20;
/// A potion skill is held back this long after a drink.
const GAP_MS: u64 = 6_000;

/// What a potion restores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pool {
    /// Hit points.
    Health,
    /// Mana.
    Mana,
}

/// The pool a bot with these percentages needs restored first, if any.
pub fn needed(hp_pct: u8, mp_pct: u8) -> Option<Pool> {
    if hp_pct < HEALTH_BELOW_PCT {
        Some(Pool::Health)
    } else if mp_pct < MANA_BELOW_PCT {
        Some(Pool::Mana)
    } else {
        None
    }
}

/// The potion to drink: the bag stack in the lowest slot whose template `usable` gives a use skill
/// for (`None` for a template that restores something else, works only at a place or is cooling
/// down). Returns the skill and the item.
pub fn pick<'a>(
    bag: impl Iterator<Item = (u16, &'a Item)>,
    usable: impl Fn(u32) -> Option<u32>,
) -> Option<(u32, Item)> {
    bag.filter(|(_, i)| i.count > 0)
        .filter_map(|(slot, i)| Some((slot, usable(i.template)?, *i)))
        .min_by_key(|&(slot, _, _)| slot)
        .map(|(_, skill, item)| (skill, item))
}

/// The potion duty (see the module docs). Returns whether a potion was drunk.
pub fn duty(ctx: &mut Ctx<'_>) -> bool {
    if !ctx.cfg.behavior.potions {
        return false;
    }
    let now = ctx.now_ms;
    let picked = {
        let st = &*ctx.state;
        if st.me.dead
            || !st.me.spawned
            || st.me.obj == 0
            || !ctx.combat.busy()
            || st.trade.active()
            || st.place.loading()
        {
            return false;
        }
        let Some(pool) = needed(st.me.hp_pct(), st.me.mp_pct()) else {
            return false;
        };
        let world = ctx.world;
        let usable = |template: u32| {
            let r = world.item_recovery(template);
            let restores = match pool {
                Pool::Health => r.health,
                Pool::Mana => r.mana,
            };
            let skill = world.item_use_skill(template);
            (restores
                && skill != 0
                && world.skill_needs(skill).is_empty()
                && st.cooldown_ready(skill, now))
            .then_some(skill)
        };
        pick(st.bag.iter().map(|(slot, item)| (*slot, item)), usable)
            .map(|(skill, item)| (skill, item, st.me.obj, pool))
    };
    let Some((skill, item, me, pool)) = picked else {
        return false;
    };
    ctx.send(cs::start_skill_item(skill, me, item.id, item.template, me));
    ctx.state.set_cooldown(skill, now + GAP_MS);
    ctx.log.debug(format!(
        "drinking potion {} ({pool:?} is low)",
        item.template
    ));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u64, template: u32, count: i32) -> Item {
        Item {
            id,
            template,
            count,
        }
    }

    #[test]
    fn health_comes_first_then_mana_and_a_healthy_bot_needs_nothing() {
        assert_eq!(needed(39, 100), Some(Pool::Health));
        assert_eq!(needed(10, 5), Some(Pool::Health));
        assert_eq!(needed(40, 19), Some(Pool::Mana));
        assert_eq!(needed(40, 20), None);
        assert_eq!(needed(100, 100), None);
    }

    #[test]
    fn the_lowest_slot_with_a_usable_potion_is_drunk() {
        let bag = [
            (5u16, item(1, 100, 3)),
            (2, item(2, 200, 0)),
            (3, item(3, 300, 4)),
            (7, item(4, 100, 1)),
        ];
        let usable = |t: u32| (t == 100 || t == 200).then_some(t + 1);
        let (skill, it) = pick(bag.iter().map(|(s, i)| (*s, i)), usable).unwrap();
        assert_eq!((skill, it.id), (101, 1), "an empty stack is skipped");
        assert!(pick(bag.iter().map(|(s, i)| (*s, i)), |_| None).is_none());
        assert!(pick(std::iter::empty(), usable).is_none());
    }
}
