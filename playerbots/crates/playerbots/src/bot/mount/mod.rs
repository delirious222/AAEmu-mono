//! Mounts and gliders: a bot rides the mate of a mount summon item it owns on long overland
//! trips, gets off for a fight, a talk, a harvest or a dungeon door, dismisses the mate when it
//! has stood idle, wears a glider on its back and glides down a cliff in its way.
//!
//! | Piece | Where | What |
//! | --- | --- | --- |
//! | [`plan`] | pure | When to summon, ride, leave and dismiss, the refusal back-off, [`plan::find_ledge`], and the vendor buy ([`plan::buy_step`], [`plan::pick_vendor`]). |
//! | [`duty`] | here | The glue the brain calls every tick: reads the bag, the equipment and the terrain, carries out the acts, and walks to a merchant to buy a mount item when the bag holds none. |
//! | [`Mem`] | here | One per bot, behind the travel state's pointer: the phase, the mate, the glider, the vendor buy and the clocks. |
//!
//! # What the server answers
//!
//! * A mount is the `SummonMate` item's use skill (special effect `SpawnPet`, type 24,
//!   `systems/skills/effects/special/misc.rs:643` -> `systems/vehicles/mates.rs:920`
//!   `spawn_mount`), then `CSMountMatePacket` (0x0a7) and `SCUnitAttached` (point 1). The mate
//!   appears 3 m in front of the owner and its unit state names its object id and `tl`.
//! * A glider is a back-slot item (`item_backpacks.backpack_type_id = 2`) whose use skill the
//!   client starts with the item as caster; the server checks the back slot and the item's own
//!   skill (`systems/skills/glider.rs:34`, `handlers.rs:183`). The flight itself is client
//!   physics; the bot moves itself and sends the glide stance (4) in its `CSMoveUnit` updates.
//! * A refusal is silent in most mount paths (`mates.rs:334` only logs). The feature therefore
//!   has a deadline for every request and a back-off after a timeout or an `SCErrorMsg`, and
//!   never sends the same request every tick.
//!
//! Memory: [`Mem`] lives in [`crate::bot::travel::Inner`], so `size_of::<Bot>()` does not grow.
//! A bot allocates the travel state on its first tick anyway (the portal duty), so the mount
//! feature adds no fixed cost to a bot that never rides.
//!
//! # Buying the item
//!
//! GM commands are banned, so a mount item comes from the bag or from a merchant: with
//! `[mounts] buy_from_vendor`, a bot that stands with an empty bag walks to the closest merchant
//! that sells a rideable summon item it may use and afford (`Mounts::vendor_mounts`), sends
//! `CSBuyItemsPacket` within the interaction reach and waits for the item task. The purchase is
//! silent (a refusal shows as nothing), so a buy backs off after a short wait. The brain yields
//! an idle goal and starts no other goal while the walk runs (`Brain::tick`,
//! `Brain::start_goal_with`); a fight or a busy state pauses it and freezes its clocks.

pub mod plan;

#[cfg(test)]
mod tests;

use aa_proto::cs;
use aa_proto::sc_travel::attach_point;
use aa_proto::sc_world::BACKPACK_SLOT;
use aa_world::{Vec3, World};
use rustc_hash::FxHashMap;

use crate::bot::ctx::Ctx;
use crate::bot::gear::refused_since;
use crate::bot::motion::Pace;
use crate::bot::state::{BotState, Item, UnitKind};

pub use plan::{
    Act, Acts, Buy, BuyFacts, BuyOut, Facts, ItemRef, Ledge, Mem, Phase, Rules, VendorCandidate,
    BUY_REFUSE_MS, BUY_VENDOR_REACH_M, DISMOUNT_WAIT_MS, DRY_LAND_M, EQUIP_WAIT_MS, GLIDE_GAP_MS,
    GLIDE_MIN_REMAINING_M, GLIDE_REFUSE_MS, ITEM_WAIT_MS, MATE_OBJ_WAIT_MS, MOUNT_REACH_M,
    MOUNT_WAIT_MS, NO_ITEM_MS, REFUSE_MS, RETRY_MS, SUMMON_RETRY_MS, SUMMON_WAIT_MS,
};

/// The `[mounts]` rules of this process.
pub fn rules(cfg: &crate::config::MountsCfg) -> Rules {
    Rules {
        mounts: cfg.mounts,
        gliders: cfg.gliders,
        summon_over_m: cfg.summon_over_m,
        dismount_under_m: cfg.dismount_under_m,
        idle_despawn_ms: u64::from(cfg.idle_despawn_secs) * 1_000,
        glide_drop_m: cfg.glide_drop_m,
        glide_lookahead_m: cfg.glide_lookahead_m,
    }
}

/// One brain tick of the feature. Cheap when nothing is owned: one pass over the bag, the
/// equipment and (only with a worn glider and a long trip) the terrain ahead.
pub fn duty(ctx: &mut Ctx<'_>) {
    let (base_run, base_walk) = (ctx.cfg.bots.move_speed, ctx.cfg.bots.walk_speed);
    ctx.motion.set_speeds(base_run, base_walk);
    let cfg = &ctx.cfg.mounts;
    if !cfg.enabled || (!cfg.mounts && !cfg.gliders) {
        return;
    }
    if !ctx.state.me.spawned || ctx.state.me.dead || ctx.state.me.obj == 0 {
        return;
    }
    let now = ctx.now_ms;
    let rules = rules(cfg);
    let level = ctx.state.me.level;
    let me_obj = ctx.state.me.obj;
    let note = ctx.state.travel.skill_note();
    let mut mem = std::mem::take(ctx.state.travel.mount_mut());
    // A skill the server answered since the request: the summon was refused, or the glider
    // deploy was. Both back off; the physical glide already started is allowed to land.
    if mem.glide_sent_ms != 0 {
        if let Some(n) = note {
            if n.skill == mem.glide_skill && n.at_ms >= mem.glide_sent_ms {
                if n.result != 0 {
                    mem.glide_off_until_ms = now.saturating_add(GLIDE_REFUSE_MS);
                    ctx.log.debug(format!(
                        "mount: the server refused the glider (result {})",
                        n.result
                    ));
                }
                mem.glide_sent_ms = 0;
                mem.glide_skill = 0;
            }
        }
    }
    if let Some(since) = mem.awaiting_since() {
        if refused_since(&ctx.state.errors, since) {
            ctx.log
                .debug("mount: the server refused the mount request; backing off");
            mem.on_refused(now);
        }
    }
    if let Some(p) = mem.glider_pending {
        if refused_since(&ctx.state.errors, p.sent_ms) {
            ctx.log
                .debug("mount: the server refused the glider move; backing off");
            mem.glider_pending = None;
            mem.glider_off_until_ms = now.saturating_add(REFUSE_MS);
        }
    }
    let equipped = equipped_glider(ctx.world, &ctx.state.equipment);
    let back_blocked = ctx
        .state
        .equipment
        .iter()
        .any(|e| e.slot == BACKPACK_SLOT && ctx.world.mounts().glider(e.template).is_none());
    let bag_glider = if back_blocked {
        None
    } else {
        glider_in_bag(ctx.world, &ctx.state.bag, level, cfg.glider_item)
    };
    let bag_mount = mount_in_bag(ctx.world, &ctx.state.bag, level, cfg.item);
    let default_mount = if cfg.item != 0 {
        Some(cfg.item)
    } else {
        ctx.world.mounts().default_mount(level)
    };
    let default_glider = if cfg.glider_item != 0 {
        Some(cfg.glider_item)
    } else {
        ctx.world.mounts().default_glider(level)
    };
    let busy = {
        let st = &*ctx.state;
        st.trade.active()
            || st.place.in_instance()
            || st.place.loading()
            || st.travel.busy()
            || st.vehicle.boat().is_some()
            || (st.vehicle.seat().is_some() && !mem.mounted())
            || ctx.motion.teleporting()
            || ctx.motion.gliding()
    };
    let glide_path = ctx
        .motion
        .remaining()
        .is_some_and(|r| r >= GLIDE_MIN_REMAINING_M);
    let ledge = if rules.gliders
        && !mem.mounted()
        && !busy
        && !ctx.motion.gliding()
        && !ctx.motion.awaits_path()
        && glide_path
        && equipped.is_some()
    {
        let ground = ctx.state.place.ground(ctx.world);
        plan::find_ledge(
            |x, y| ground.ground_z(x, y),
            ctx.state.me.pos,
            ctx.motion.yaw(),
            rules.glide_lookahead_m,
            rules.glide_drop_m,
        )
    } else {
        None
    };
    let mut facts = Facts::idle(now, rules);
    facts.me_pos = ctx.state.me.pos;
    facts.moving = ctx.motion.is_moving();
    facts.remaining = ctx.motion.remaining();
    facts.combat = ctx.combat.busy() || !ctx.state.threats.is_empty();
    facts.busy = busy;
    facts.gm = ctx.cfg.bots.gm_bootstrap;
    facts.mount_item = bag_mount;
    facts.glider_item = bag_glider;
    facts.back_blocked = back_blocked;
    facts.glider_equipped = equipped;
    facts.skill_note = note;
    facts.ledge = ledge;
    facts.default_mount = default_mount;
    facts.default_glider = default_glider;
    let acts = plan::step(&mut mem, &facts);
    for act in acts {
        match act {
            Act::GrantMount { template } => {
                if ctx.gm(&format!("/item add self {template} 1")) {
                    ctx.log.debug(format!(
                        "mount: asking the GM for the summon item {template}"
                    ));
                } else {
                    mem.phase = Phase::Idle;
                    mem.refused_until_ms = now.saturating_add(NO_ITEM_MS);
                }
            }
            Act::Summon {
                item_id,
                template,
                skill,
            } => {
                if skill == 0 {
                    mem.phase = Phase::Idle;
                    mem.refused_until_ms = now.saturating_add(NO_ITEM_MS);
                } else {
                    ctx.out.push(cs::start_skill_item(
                        skill, me_obj, item_id, template, me_obj,
                    ));
                    ctx.log.debug(format!(
                        "mount: summoning the mount with item {template} (skill {skill})"
                    ));
                }
            }
            Act::Mount { tl } => {
                ctx.out.push(cs::mount_mate(
                    tl,
                    attach_point::DRIVER,
                    cs::MOUNT_REASON_FORWARD,
                ));
                ctx.log.debug(format!("mount: boarding the mate {tl}"));
            }
            Act::Dismount { tl } => {
                ctx.out.push(cs::unmount_mate(
                    tl,
                    attach_point::DRIVER,
                    cs::MOUNT_REASON_FORWARD,
                ));
                ctx.log.debug(format!("mount: leaving the mate {tl}"));
            }
            Act::Despawn { tl } => {
                ctx.out.push(cs::remove_mate(tl));
                ctx.log.debug(format!("mount: dismissing the mate {tl}"));
            }
            Act::GrantGlider { template } => {
                if !ctx.gm(&format!("/item add self {template} 1")) {
                    mem.glider_pending = None;
                    mem.glider_off_until_ms = now.saturating_add(NO_ITEM_MS);
                }
            }
            Act::EquipGlider {
                item_id,
                template,
                bag_slot,
            } => match u8::try_from(bag_slot) {
                Ok(slot) => {
                    ctx.out
                        .push(cs::equip_into_empty(BACKPACK_SLOT, slot, item_id));
                    ctx.log
                        .debug(format!("mount: putting on the glider {template}"));
                }
                Err(_) => {
                    mem.glider_pending = None;
                    mem.glider_off_until_ms = now.saturating_add(NO_ITEM_MS);
                }
            },
            Act::Glide {
                item_id,
                template,
                skill,
                dir,
            } => {
                if skill != 0
                    && ctx
                        .motion
                        .begin_glide(dir, cfg.glide_speed, cfg.glide_descent, now)
                {
                    ctx.out.push(cs::start_skill_item(
                        skill, me_obj, item_id, template, me_obj,
                    ));
                    ctx.log
                        .debug(format!("mount: gliding down (skill {skill})"));
                } else {
                    mem.last_glide_ms = 0;
                    mem.glide_off_until_ms = now.saturating_add(GLIDE_REFUSE_MS);
                }
            }
        }
    }
    // The vendor buy: a bot whose bag holds no mount item walks to a merchant that sells one
    // and buys it (the purchase is silent: the item landing in the bag is the success). The
    // brain yields the goal and gates new ones while it runs (see `Brain::tick`).
    buy_duty(ctx, &mut mem, &facts, busy);
    if mem.mounted() {
        ctx.motion.set_speeds(cfg.speed, cfg.speed);
        if mem.mate_obj != 0 && ctx.motion.move_obj() != mem.mate_obj {
            // The rider and the mate are one body: the client sends the mount's moves
            // (`world/session.rs:1191` ignores a riding player's own moves). The mate appeared
            // 3 m in front, so take its position once.
            ctx.motion.set_move_obj(mem.mate_obj);
            if let Some(pos) = mem.mate_pos {
                ctx.motion.set_position(pos);
            }
        }
    } else {
        ctx.motion.set_speeds(base_run, base_walk);
        if ctx.motion.move_obj() != ctx.state.me.obj {
            ctx.motion.set_move_obj(0);
        }
    }
    *ctx.state.travel.mount_mut() = mem;
}

/// The vendor buy of one tick: picks an offer when the bot stands with an empty bag, then walks,
/// buys and waits for the item. A fight or a busy state pauses it; the brain's `buy_go` flag says
/// the goal was yielded.
fn buy_duty(ctx: &mut Ctx<'_>, mem: &mut Mem, facts: &Facts, busy: bool) {
    let cfg = &ctx.cfg.mounts;
    let now = facts.now_ms;
    if mem.buy.is_none()
        && cfg.enabled
        && cfg.mounts
        && cfg.buy_from_vendor
        && facts.mount_item.is_none()
        && !busy
        && !facts.combat
        && !facts.moving
        && !mem.mounted()
        && mem.phase == Phase::Idle
        && now >= mem.buy_off_until_ms
    {
        match vendor_offer(ctx, cfg.item) {
            Some(target) => {
                ctx.log.debug(format!(
                    "mount: walking to merchant {} to buy the mount item {} ({} copper)",
                    target.npc, target.item, target.price
                ));
                mem.buy = Some(Buy {
                    target,
                    sent_ms: 0,
                    walk_since_ms: now,
                });
            }
            None => {
                // nothing to buy here for a while (no offer, none affordable, none in range)
                mem.buy_off_until_ms = now.saturating_add(BUY_REFUSE_MS);
            }
        }
    }
    let Some(buy0) = mem.buy else {
        return;
    };
    let mut buy = buy0;
    let go = mem.buy_go && !busy && !facts.combat;
    let vendor_obj = vendor_in_reach(ctx.state, buy.target.npc, ctx.state.me.pos);
    match plan::buy_step(
        &mut buy,
        &BuyFacts {
            now_ms: now,
            go,
            bag_item: facts.mount_item.is_some(),
            vendor_obj,
        },
    ) {
        BuyOut::Nothing => mem.buy = Some(buy),
        BuyOut::WalkTo { x, y, radius } => {
            ctx.travel(x, y, radius, Pace::Run);
            mem.buy = Some(buy);
        }
        BuyOut::Buy {
            npc_obj,
            item,
            grade,
        } => {
            ctx.out.push(cs::buy_items(
                npc_obj,
                &[cs::BuyItem {
                    item,
                    grade,
                    count: 1,
                    currency: cs::SHOP_MONEY,
                }],
            ));
            ctx.log.debug(format!(
                "mount: buying the mount item {item} from merchant {} for {} copper",
                buy.target.npc, buy.target.price
            ));
            mem.buy = Some(buy);
        }
        BuyOut::Landed => {
            mem.buy = None;
            // the no-item back-off no longer applies: the next long trip may summon at once
            mem.refused_until_ms = 0;
            ctx.log.debug(format!(
                "mount: the mount item {} is in the bag",
                buy.target.item
            ));
        }
        BuyOut::GiveUp => {
            mem.buy = None;
            mem.buy_off_until_ms = now.saturating_add(BUY_REFUSE_MS);
            ctx.log.debug(format!(
                "mount: the buy of the mount item {} from merchant {} did not land; backing off",
                buy.target.item, buy.target.npc
            ));
        }
    }
}

/// The offers around the bot: every vendor-sold mount item that a spawned merchant sells, with
/// the nearest spawn of that merchant and the horizontal distance to it.
fn vendor_offer(ctx: &Ctx<'_>, configured: u32) -> Option<VendorCandidate> {
    let mounts = ctx.world.mounts();
    let me = ctx.state.me.pos;
    let mut cands: Vec<VendorCandidate> = Vec::new();
    for v in mounts.vendor_mounts() {
        if configured != 0 && v.item != configured {
            continue;
        }
        let Some(m) = mounts.mount(v.item) else {
            continue;
        };
        let Some(spawn) = ctx
            .world
            .nearest_npc_spawn(v.npc, Vec3::new(me[0], me[1], me[2]))
        else {
            continue;
        };
        cands.push(VendorCandidate {
            npc: v.npc,
            item: v.item,
            grade: v.grade,
            price: v.price,
            level_req: m.level_req,
            x: spawn.x,
            y: spawn.y,
            dist_m: plan::distance(me, [spawn.x, spawn.y, me[2]]),
        });
    }
    plan::pick_vendor(&cands, ctx.state.me.level, ctx.state.me.money)
}

/// The vendor unit in reach: the nearest living NPC of `template` within [`BUY_VENDOR_REACH_M`]
/// of the bot (the server allows 3 m plus a 2 m tolerance).
fn vendor_in_reach(state: &BotState, template: u32, me: [f32; 3]) -> Option<u32> {
    state
        .units
        .iter()
        .filter(|(_, u)| u.kind == UnitKind::Npc && u.id == template && !u.dead())
        .map(|(&obj, u)| (u.dist2d(me), obj))
        .filter(|(d, _)| *d <= BUY_VENDOR_REACH_M)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, obj)| obj)
}

/// The bot died, left the world or entered an instance: its mate is gone (the server removes the
/// active mates on instance entry and logout, `systems/instances/dungeon.rs:524`,
/// `systems/vehicles/mod.rs:531`).
pub fn on_gone(
    state: &mut crate::bot::state::BotState,
    motion: &mut crate::bot::motion::Motion,
    out: &mut Vec<cs::Out>,
    base: (f32, f32),
) {
    let mut mem = std::mem::take(state.travel.mount_mut());
    if mem.mate_tl != 0 {
        // A teleport, a death or an instance load may leave the mate behind; the server removes
        // an active mate by its timeline id (and unmounts the rider first).
        out.push(cs::remove_mate(mem.mate_tl));
    }
    mem.on_gone();
    *state.travel.mount_mut() = mem;
    motion.end_glide();
    motion.set_move_obj(0);
    motion.set_speeds(base.0, base.1);
}

/// The mount summon item in the bag: the configured template when it is set, else any rideable
/// mount of the bot's level. The lowest template (then bag slot) wins, so a bot with two summons
/// always picks the same one.
fn mount_in_bag(
    world: &World,
    bag: &FxHashMap<u16, Item>,
    level: u8,
    configured: u32,
) -> Option<ItemRef> {
    let mounts = world.mounts();
    let mut best: Option<(u32, u16, ItemRef)> = None;
    for (&slot, item) in bag {
        if configured != 0 && item.template != configured {
            continue;
        }
        let Some(m) = mounts.mount(item.template) else {
            continue;
        };
        if m.level_req > level {
            continue;
        }
        let key = (item.template, slot);
        if best.as_ref().is_some_and(|b| (b.0, b.1) <= key) {
            continue;
        }
        best = Some((
            key.0,
            key.1,
            ItemRef {
                item_id: item.id,
                template: item.template,
                skill: m.use_skill,
                bag_slot: slot,
            },
        ));
    }
    best.map(|b| b.2)
}

/// The glider in the bag (not the one worn): the configured template when set, else any glider
/// of the bot's level.
fn glider_in_bag(
    world: &World,
    bag: &FxHashMap<u16, Item>,
    level: u8,
    configured: u32,
) -> Option<ItemRef> {
    let gliders = world.mounts();
    let mut best: Option<(u32, u16, ItemRef)> = None;
    for (&slot, item) in bag {
        if configured != 0 && item.template != configured {
            continue;
        }
        let Some(g) = gliders.glider(item.template) else {
            continue;
        };
        if g.level_req > level {
            continue;
        }
        let key = (item.template, slot);
        if best.as_ref().is_some_and(|b| (b.0, b.1) <= key) {
            continue;
        }
        best = Some((
            key.0,
            key.1,
            ItemRef {
                item_id: item.id,
                template: item.template,
                skill: g.use_skill,
                bag_slot: slot,
            },
        ));
    }
    best.map(|b| b.2)
}

/// The glider in the back slot.
fn equipped_glider(world: &World, equipment: &[aa_proto::sc_world::EquipSlot]) -> Option<ItemRef> {
    let e = equipment.iter().find(|e| e.slot == BACKPACK_SLOT)?;
    let g = world.mounts().glider(e.template)?;
    Some(ItemRef {
        item_id: e.id,
        template: e.template,
        skill: g.use_skill,
        bag_slot: u16::from(BACKPACK_SLOT),
    })
}
