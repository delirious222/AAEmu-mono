//! Unidentified pieces: a bot out of a fight opens the ones its bag holds.
//!
//! The equipment a monster leaves often arrives unidentified (the "Unidentified" templates, and
//! the pouches beside them): its use skill gains the content of a loot pack, so using the item
//! turns it into a wearable piece of a rolled grade (or a pouch into its goods). The duty runs
//! every brain tick but only acts out of a fight: the bot is alive and in the world, not trading
//! or loading, not carrying a trade pack (a bag change may fail there) and its equip is not
//! waiting for an answer. It opens the bag item in the lowest slot that opens
//! (`World::item_opens_loot`, works anywhere, off its cooldown) with `CSStartSkill` like a quest
//! item use, one piece at a time with a gap of [`GAP_MS`] plus a little jitter, so a night of
//! grinding is not one burst of fifty openings.
//!
//! What the opening left in the bag the equip duty picks up on its next look.

use aa_proto::cs;

use crate::bot::ctx::Ctx;
use crate::bot::state::Item;

/// One opening is held back this long (plus a little jitter).
pub const GAP_MS: u64 = 3_000;

/// The bag item to open: the stack in the lowest slot whose template opens (`usable` answers the
/// use skill for the ones that work anywhere and are off their cooldown). Returns the skill and
/// the item.
pub fn pick<'a>(
    bag: impl Iterator<Item = (u16, &'a Item)>,
    usable: impl Fn(u32) -> Option<u32>,
) -> Option<(u32, Item)> {
    bag.filter(|(_, i)| i.count > 0)
        .filter_map(|(slot, i)| Some((slot, usable(i.template)?, *i)))
        .min_by_key(|&(slot, _, _)| slot)
        .map(|(_, skill, item)| (skill, item))
}

/// The open duty (see the module docs). Returns whether an item was opened.
pub fn duty(ctx: &mut Ctx<'_>) -> bool {
    if !ctx.cfg.behavior.open_unidentified {
        return false;
    }
    let now = ctx.now_ms;
    let picked = {
        let st = &*ctx.state;
        if st.me.dead
            || !st.me.spawned
            || st.me.obj == 0
            || ctx.combat.busy()
            || st.trade.active()
            || st.place.loading()
        {
            return false;
        }
        let open_ready = st.gear.as_deref().is_none_or(|g| now >= g.next_open_ms);
        if !open_ready {
            return false;
        }
        let world = ctx.world;
        let usable = |template: u32| {
            let skill = world.item_use_skill(template);
            (world.item_opens_loot(template)
                && skill != 0
                && world.skill_needs(skill).is_empty()
                && st.cooldown_ready(skill, now))
            .then_some(skill)
        };
        pick(st.bag.iter().map(|(slot, item)| (*slot, item)), usable)
            .map(|(skill, item)| (skill, item, st.me.obj))
    };
    let Some((skill, item, me)) = picked else {
        return false;
    };
    ctx.send(cs::start_skill_item(skill, me, item.id, item.template, me));
    let gap = GAP_MS + ctx.rng.u64(0..GAP_MS / 2);
    ctx.state.set_cooldown(skill, now + gap);
    ctx.state.gear_mut().next_open_ms = now + gap;
    ctx.log
        .debug(format!("opening unidentified item {}", item.template));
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
    fn the_lowest_slot_opens_and_empty_stacks_and_unopenable_templates_do_not() {
        let bag = [
            (0, item(1, 100, 0)),
            (1, item(2, 300, 3)),
            (2, item(3, 200, 1)),
        ];
        let picked = pick(bag.iter().map(|(s, i)| (*s, i)), |t| match t {
            200 => Some(42),
            300 => Some(43),
            _ => None,
        });
        assert_eq!(picked, Some((43, item(2, 300, 3))));
        // nothing opens
        assert_eq!(pick(bag.iter().map(|(s, i)| (*s, i)), |_| None), None);
    }
}
