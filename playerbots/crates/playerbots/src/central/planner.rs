//! The expert rules: what each bot should be doing, in order, as a queue of intents.
//!
//! Pure and deterministic: the same view and the same knowledge give the same queue. The rules are
//! the game sense of an experienced player, priority first:
//!
//! 1. **Survive**: a badly hurt bot rests before anything else (dying is never efficient). A dead
//!    bot gets no intents at all — the local death flow owns it.
//! 2. **Level**: quests while the game has any at the bot's level — the story chain and the zone
//!    hub the quest goal already knows how to follow. A bot standing in a zone it has out-levelled
//!    (or that is too big for it) gets its quests with a *repatriate* reason: the goal plans the
//!    trip to the right zone itself. Beyond the game's quests: grind.
//! 3. **Earn**: a trade pack for a merchant of the craft level, an auction visit for a seller,
//!    gear for whoever's worn set falls behind its tier (the knowledge says where the tier
//!    comes from: a merchant, a bench, or the auction and the drops).
//! 4. **Live**: fish, build a house, sail, work a recipe — by temperament. A crafter gets the
//!    top recipe its level has reached; when that recipe is cast on a placed workbench and the
//!    bot has no house, the house is planned first — the chain of intents, not one doomed cast.
//! 5. **Fight (by taste)**: a bot with a strong `pvp` trait duels; a very strong one also takes
//!    the war of the zones, the pack carriers on the road and the guild's siege — always inside
//!    the `[pvp]` switches, which the [`Policy`] lends the planner and the goals re-check.
//! 6. **Fill**: wander, rest — the always-possible tail that keeps the bot moving while the
//!    situation makes nothing else reachable.
//!
//! A kind the bot recently failed (the executor reported it) goes to the tail for a while: the
//! goal's own cooldown would only reject it, and the queue must keep flowing.

use crate::bot::cmd::GoalKind;
use crate::roster::Temperament;

use super::knowledge::Knowledge;

/// Priorities, higher = more urgent. The executor interrupts a running goal for a head that
/// outranks it by more than the preemption gap (`[central] preempt_gap`).
pub mod prio {
    /// Hurt: rest now.
    pub const REST_NOW: u8 = 100;
    /// Level up (quests, or grind when there are no quests left).
    pub const LEVEL: u8 = 80;
    /// Earn money with a pack or the auction house, or fill a gear gap that hurts.
    pub const EARN: u8 = 60;
    /// The temperament pastimes.
    pub const PASTIME: u8 = 40;
    /// The low keep-busy work (a gear pass when nothing is behind its tier).
    pub const GEAR_FILL: u8 = 30;
    /// The always-possible fillers.
    pub const FILLER: u8 = 20;
}

/// Hit points (percent) below which resting comes before everything.
pub const REST_HP_PCT: u8 = 35;
/// How long a failed goal keeps its low standing (the goal's own cooldown is 60 s).
pub const FAIL_TTL_SECS: u32 = 90;
/// The gear deficit (0..=1, how far the core slots are behind the bot's tier) from which the
/// gear goal ranks as earning work instead of a low keep-busy pass.
pub const GEAR_GAP_EARN: f32 = 0.2;
/// The `pvp` trait from which a bot duels (moderate: it duels and defends).
pub const PVP_MODERATE: f32 = 0.5;
/// The `pvp` trait from which a bot also goes to war: the zone wars, the ganks, the sieges.
pub const PVP_HIGH: f32 = 0.8;

/// What a goal is pointed at when the rule knows better than the goal's own defaults. The goal
/// is still free to refuse (the knowledge may be staler than the bot's bag); the focus only
/// names what to try.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Focus {
    /// The item template the goal is about: the crafting goal takes it as the recipe's product
    /// (it overrides `[crafting] item`), a gear goal names the piece to hunt for.
    Item(u32),
}

/// The policy switches the executor's config lends the planner: a rule never queues what the
/// config forbids. Every guard stays in force — the goal re-checks its own switches at start,
/// the planner only keeps the queue honest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Policy {
    /// `[pvp] enabled`: the pvp goals exist at all.
    pub pvp: bool,
    /// `[pvp] warzone`: bots fight in zones at war.
    pub warzone: bool,
    /// `[pvp] gank`: bots ambush trade-pack carriers.
    pub gank: bool,
    /// `[crafting] enabled` with an item configured: a bench job is a real option.
    pub crafting: bool,
}

/// One entry of a bot's queue: what to do, how urgently, and why (for the log).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intent {
    /// Bumped on every plan; the executor reports completions and failures by it.
    pub seq: u64,
    /// The goal to run.
    pub kind: GoalKind,
    /// How urgent, see [`prio`].
    pub priority: u8,
    /// The rule that asked for it.
    pub why: &'static str,
    /// What the goal is pointed at, when the rule knows ([`Focus`]).
    pub focus: Option<Focus>,
}

/// What the planner knows about one bot at one sweep.
#[derive(Debug, Clone, Default)]
pub struct BotView {
    pub id: u32,
    pub level: u8,
    /// 0..=100.
    pub hp_pct: u8,
    /// The client zone key the bot stands in (0 = unknown).
    pub zone_key: u16,
    /// Money carried (copper).
    pub money: i64,
    pub dead: bool,
    /// The bot carries a trade pack or a catch (only its trade run may run).
    pub pack_busy: bool,
    pub has_house: bool,
    /// How far the bot's worn set is behind its tier (0..=1, [`GEAR_GAP_EARN`] from which it
    /// hurts); the executor reports it, 0 while nothing has been said yet.
    pub gear_gap: f32,
    /// The bot's traits (from the roster).
    pub temperament: Temperament,
}

/// Whether the bot's recent failures say `kind` is not worth the queue's head right now.
pub type Fails = dyn Fn(GoalKind) -> bool;

/// The queue for `v`, best first. One intent per goal kind at most.
pub fn plan(
    v: &BotView,
    k: &Knowledge,
    policy: &Policy,
    failed: &Fails,
    seq: &mut u64,
) -> Vec<Intent> {
    let mut out = Vec::new();
    // One intent per goal kind: the first rule that asks for a kind wins, the later ones stand
    // down (the crafter's place-before-recipe chain must not double the homebody's house).
    let mut queued = [false; GoalKind::COUNT];
    let mut seq = |kind: GoalKind, priority: u8, why: &'static str, focus: Option<Focus>| {
        let i = kind.index();
        if queued[i] {
            return;
        }
        queued[i] = true;
        *seq += 1;
        out.push(Intent {
            seq: *seq,
            kind,
            priority,
            why,
            focus,
        });
    };
    // A dead bot gets nothing: the local death flow owns it (resurrection, reconnection).
    if v.dead {
        return Vec::new();
    }
    let t = &v.temperament;
    // 1. Survive: rest before anything else. A pack carrier may only run its trade run; the
    //    pack's own goal is already running and the queue keeps out of the way.
    if v.hp_pct < REST_HP_PCT {
        seq(GoalKind::Rest, prio::REST_NOW, "hurt", None);
    }
    // 2. Level: quests while the game has them, grind otherwise (and for the fighters who
    //    prefer it). A zone that no longer fits gets the repatriate reason — the quest goal
    //    plans the trip to the zone of the bot's level.
    let zone_ok = k.zone_fits(v.level, v.zone_key);
    let quests_left = k.quests_exist_for(v.level);
    if quests_left {
        seq(
            GoalKind::Quest,
            prio::LEVEL,
            if zone_ok {
                "quests"
            } else {
                "repatriate to a zone of my level"
            },
            None,
        );
    }
    if !quests_left || t.combat >= 0.6 || !zone_ok {
        seq(GoalKind::Grind, prio::LEVEL, "monsters of my level", None);
    }
    // 3. Earn. A pack carrier keeps only its trade run (the executor enforces it too; the
    //    queue does not fight it).
    if !v.pack_busy && t.merchant >= 0.5 && v.level >= k.min_pack_level {
        seq(GoalKind::TradeRun, prio::EARN, "a trade pack", None);
    }
    if !v.pack_busy && t.merchant >= 0.4 {
        seq(
            GoalKind::Auction,
            prio::EARN,
            "sell and buy at the auction",
            None,
        );
    }
    // Gear: earning work when the worn set is behind the tier, a low pass otherwise (the goal
    // still equips whatever better piece turns up in the bag).
    let (gear_prio, gear_why) = if v.gear_gap >= GEAR_GAP_EARN {
        (prio::EARN, k.gear_note(v.level))
    } else {
        (prio::GEAR_FILL, "wear the best of my level")
    };
    seq(GoalKind::Gear, gear_prio, gear_why, None);
    // 4. Live: the temperament pastimes.
    if !v.pack_busy && t.fisher >= 0.6 {
        seq(GoalKind::Fish, prio::PASTIME, "a good fishing spot", None);
    }
    if !v.pack_busy && t.homebody >= 0.6 && !v.has_house {
        seq(GoalKind::Housing, prio::PASTIME, "a house of my own", None);
    }
    if !v.pack_busy && t.sailor >= 0.6 && v.level >= 15 {
        seq(GoalKind::Sail, prio::PASTIME, "a trip by sea", None);
    }
    if !v.pack_busy && t.farmer >= 0.6 {
        seq(GoalKind::Farm, prio::PASTIME, "the crops", None);
    }
    // A crafter works the top recipe its level has reached. When the recipe is cast on a
    // placed workbench (no public bench offers it) and the bot has no house, the house comes
    // first in the queue: the chain materials → place → cast, not one doomed cast.
    if !v.pack_busy && policy.crafting && t.crafter >= 0.6 && v.level >= 10 {
        if let Some(c) = k.craft_pick(v.level) {
            if c.needs_place() && !v.has_house {
                seq(
                    GoalKind::Housing,
                    prio::PASTIME,
                    "a place to work my recipe's bench",
                    None,
                );
            }
            let why = if c.chain.is_empty() {
                "a recipe at the bench"
            } else {
                "a recipe, its materials chain first"
            };
            seq(
                GoalKind::Crafting,
                prio::PASTIME,
                why,
                Some(Focus::Item(c.product)),
            );
        }
    }
    // The trader and the company-lover meet people: a trade is always worth a pause.
    if !v.pack_busy && (t.trader >= 0.6 || t.socialite >= 0.6) {
        seq(GoalKind::Trade, prio::PASTIME, "a deal with somebody", None);
    }
    // 5. Fight by taste, inside the `[pvp]` switches the policy lends: a moderate pvp trait
    //    duels (and defends — the reflex stays local), a high one also takes the wars.
    if policy.pvp && !v.pack_busy && t.pvp >= PVP_MODERATE {
        seq(GoalKind::Duel, prio::PASTIME, "a friendly duel", None);
    }
    if policy.pvp && t.pvp >= PVP_HIGH {
        if policy.warzone {
            seq(
                GoalKind::Warzone,
                prio::PASTIME,
                "the war of the zone",
                None,
            );
        }
        if policy.gank && !v.pack_busy {
            seq(
                GoalKind::Gank,
                prio::PASTIME,
                "pack carriers on the road",
                None,
            );
        }
        seq(GoalKind::Siege, prio::PASTIME, "the guild's siege", None);
    }
    // 6. Fill: what is always possible, so the queue never runs dry on a bot that is free.
    seq(GoalKind::Wander, prio::FILLER, "see the place", None);
    seq(GoalKind::Rest, prio::FILLER, "recover", None);
    // A kind that just failed goes to the tail: the goal would only cool down.
    out.sort_by_key(|i| failed(i.kind));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::central::knowledge::CraftBrief;

    fn k() -> Knowledge {
        Knowledge {
            zones: std::collections::HashMap::new(),
            min_pack_level: 10,
            max_quest_level: 50,
            ..Knowledge::default()
        }
    }

    /// The switches on: the everyday policy of a bot fleet that may craft and fight.
    fn policy() -> Policy {
        Policy {
            pvp: true,
            warzone: true,
            gank: true,
            crafting: true,
        }
    }

    fn view() -> BotView {
        BotView {
            id: 1,
            level: 20,
            hp_pct: 100,
            zone_key: 0,
            money: 1_000,
            dead: false,
            pack_busy: false,
            has_house: false,
            gear_gap: 0.0,
            temperament: Temperament::NEUTRAL,
        }
    }

    fn kinds(v: &BotView, k: &Knowledge) -> Vec<GoalKind> {
        let mut seq = 0;
        plan(v, k, &policy(), &|_| false, &mut seq)
            .into_iter()
            .map(|i| i.kind)
            .collect()
    }

    #[test]
    fn a_healthy_bot_levels_first_and_fills_last() {
        let q = kinds(&view(), &k());
        assert_eq!(q.first(), Some(&GoalKind::Quest));
        assert_eq!(q.last(), Some(&GoalKind::Rest));
        assert!(q.contains(&GoalKind::Wander));
        // one intent per kind
        let mut sorted = q.clone();
        sorted.sort_by_key(|g| g.index());
        assert_eq!(q.len(), sorted.len());
    }

    #[test]
    fn a_hurt_bot_rests_first_and_a_dead_one_gets_nothing() {
        let mut v = view();
        v.hp_pct = 10;
        assert_eq!(kinds(&v, &k())[0], GoalKind::Rest);
        v.dead = true;
        assert!(kinds(&v, &k()).is_empty());
    }

    #[test]
    fn a_merchant_earns_a_young_bot_waits() {
        let mut v = view();
        v.temperament.merchant = 0.9;
        let q = kinds(&v, &k());
        let run = q.iter().position(|g| *g == GoalKind::TradeRun).unwrap();
        assert!(run < q.iter().position(|g| *g == GoalKind::Wander).unwrap());
        // below the pack craft level there is no trade run intent at all
        v.level = k().min_pack_level - 1;
        assert!(!kinds(&v, &k()).contains(&GoalKind::TradeRun));
    }

    #[test]
    fn an_out_levelled_zone_is_named_repatriate() {
        let mut kk = k();
        kk.zones.insert(
            7,
            super::super::knowledge::ZoneBrief {
                zone: 7,
                hub: [0.0, 0.0],
                quests: 3,
                level_lo: 1,
                level_hi: 10,
            },
        );
        let mut v = view();
        v.level = 30;
        v.zone_key = 7;
        let mut seq = 0;
        let q = plan(&v, &kk, &policy(), &|_| false, &mut seq);
        let quest = q.iter().find(|i| i.kind == GoalKind::Quest).unwrap();
        assert_eq!(quest.why, "repatriate to a zone of my level");
        // and a fitting zone just says quests
        kk.zones.insert(
            8,
            super::super::knowledge::ZoneBrief {
                zone: 8,
                hub: [0.0, 0.0],
                quests: 3,
                level_lo: 25,
                level_hi: 35,
            },
        );
        v.zone_key = 8;
        let mut seq = 0;
        let q = plan(&v, &kk, &policy(), &|_| false, &mut seq);
        assert_eq!(
            q.iter().find(|i| i.kind == GoalKind::Quest).unwrap().why,
            "quests"
        );
    }

    #[test]
    fn a_failed_kind_sinks_to_the_tail_for_a_while() {
        let v = view();
        let plain = kinds(&v, &k());
        assert_eq!(plain[0], GoalKind::Quest);
        let mut seq = 0;
        let q = plan(&v, &k(), &policy(), &|g| g == GoalKind::Quest, &mut seq);
        let quest = q.iter().position(|i| i.kind == GoalKind::Quest).unwrap();
        let wander = q.iter().position(|i| i.kind == GoalKind::Wander).unwrap();
        assert!(quest > wander, "the failed quest intent goes to the tail");
    }

    #[test]
    fn a_pack_carrier_gets_no_distracting_intents() {
        let mut v = view();
        v.pack_busy = true;
        let q = kinds(&v, &k());
        for g in q {
            assert!(
                matches!(
                    g,
                    GoalKind::Quest
                        | GoalKind::Grind
                        | GoalKind::Gear
                        | GoalKind::Wander
                        | GoalKind::Rest
                ),
                "{g:?} must not be queued for a pack carrier"
            );
        }
    }

    #[test]
    fn a_gear_behind_bot_earns_gear_a_fine_one_only_passes() {
        let mut v = view();
        // all core slots empty (the worst deficit): earning work, with the tier's source told
        v.gear_gap = 1.0;
        let mut seq = 0;
        let q = plan(&v, &k(), &policy(), &|_| false, &mut seq);
        let gear = q.iter().find(|i| i.kind == GoalKind::Gear).unwrap();
        assert_eq!(gear.priority, prio::EARN);
        assert_eq!(
            gear.why,
            "the auction, the quests and the drops carry my tier"
        );
        // a fine worn set: the low keep-busy pass
        v.gear_gap = 0.0;
        let mut seq = 0;
        let q = plan(&v, &k(), &policy(), &|_| false, &mut seq);
        let gear = q.iter().find(|i| i.kind == GoalKind::Gear).unwrap();
        assert_eq!(gear.priority, prio::GEAR_FILL);
        assert_eq!(gear.why, "wear the best of my level");
    }

    #[test]
    fn a_crafter_gets_its_recipe_and_a_house_first_when_the_bench_needs_one() {
        let mut kk = k();
        // a recipe of level 20 cast on a public bench: straight to the bench
        kk.crafts.insert(
            900,
            CraftBrief {
                id: 900,
                product: 900,
                req_level: 20,
                benches: Box::from([77u32]),
                req_doodad: 0,
                chain: Box::default(),
            },
        );
        // a recipe of level 30 cast on a placed workbench: the house first
        kk.crafts.insert(
            901,
            CraftBrief {
                id: 901,
                product: 901,
                req_level: 30,
                benches: Box::default(),
                req_doodad: 4_421,
                chain: Box::default(),
            },
        );
        kk.craft_ladder = Box::from([(20u8, 900u32), (30u8, 901u32)]);
        let mut v = view();
        v.temperament.crafter = 0.9;
        v.level = 35;
        let q = kinds(&v, &kk);
        let craft = q.iter().position(|g| *g == GoalKind::Crafting).unwrap();
        let house = q.iter().position(|g| *g == GoalKind::Housing).unwrap();
        assert!(house < craft, "the placed workbench waits for the house");
        // the same bot at level 25 only reaches the level-20 recipe: no house needed
        v.level = 25;
        let q = kinds(&v, &kk);
        assert!(!q.contains(&GoalKind::Housing));
        let mut seq = 0;
        let q = plan(&v, &kk, &policy(), &|_| false, &mut seq);
        let craft = q.iter().find(|i| i.kind == GoalKind::Crafting).unwrap();
        assert_eq!(craft.focus, Some(Focus::Item(900)));
        assert_eq!(craft.why, "a recipe at the bench");
        // the chain recipe says so in its reason
        kk.crafts.get_mut(&900).unwrap().chain = Box::from([1u32]);
        v.level = 25;
        let mut seq = 0;
        let q = plan(&v, &kk, &policy(), &|_| false, &mut seq);
        assert_eq!(
            q.iter().find(|i| i.kind == GoalKind::Crafting).unwrap().why,
            "a recipe, its materials chain first"
        );
        // with the crafting policy off, no bench job at all
        let off = Policy::default();
        v.level = 35;
        let mut seq = 0;
        let q = plan(&v, &kk, &off, &|_| false, &mut seq);
        assert!(!q.iter().any(|i| i.kind == GoalKind::Crafting));
    }

    #[test]
    fn the_crafter_and_the_homebody_do_not_queue_two_houses() {
        let mut kk = k();
        kk.crafts.insert(
            901,
            CraftBrief {
                id: 901,
                product: 901,
                req_level: 10,
                benches: Box::default(),
                req_doodad: 4_421,
                chain: Box::default(),
            },
        );
        kk.craft_ladder = Box::from([(10u8, 901u32)]);
        let mut v = view();
        v.temperament.crafter = 0.9;
        v.temperament.homebody = 0.9;
        v.level = 30;
        let q = kinds(&v, &kk);
        assert_eq!(
            q.iter().filter(|g| **g == GoalKind::Housing).count(),
            1,
            "one house intent, however many rules ask for it"
        );
    }

    #[test]
    fn a_moderate_pvp_bot_duels_a_high_one_goes_to_war() {
        let mut v = view();
        v.temperament.pvp = 0.6;
        let q = kinds(&v, &k());
        assert!(q.contains(&GoalKind::Duel));
        assert!(!q.contains(&GoalKind::Gank));
        assert!(!q.contains(&GoalKind::Warzone));
        v.temperament.pvp = 0.9;
        let q = kinds(&v, &k());
        for g in [
            GoalKind::Duel,
            GoalKind::Gank,
            GoalKind::Warzone,
            GoalKind::Siege,
        ] {
            assert!(q.contains(&g), "a war-going bot takes {g:?} too");
        }
        // a pacifist takes none of it
        v.temperament.pvp = 0.1;
        let q = kinds(&v, &k());
        assert!(!q.contains(&GoalKind::Duel));
        // the pvp switch off: not even the high trait fights
        v.temperament.pvp = 0.9;
        let off = Policy {
            pvp: false,
            ..policy()
        };
        let mut seq = 0;
        let q = plan(&v, &k(), &off, &|_| false, &mut seq);
        assert!(!q.iter().any(|i| {
            matches!(
                i.kind,
                GoalKind::Duel | GoalKind::Gank | GoalKind::Warzone | GoalKind::Siege
            )
        }));
    }

    #[test]
    fn a_trader_or_a_socialite_seeks_a_deal() {
        let mut v = view();
        v.temperament.trader = 0.8;
        assert!(kinds(&v, &k()).contains(&GoalKind::Trade));
        v.temperament.trader = 0.3;
        v.temperament.socialite = 0.8;
        assert!(kinds(&v, &k()).contains(&GoalKind::Trade));
        v.temperament.socialite = 0.3;
        assert!(!kinds(&v, &k()).contains(&GoalKind::Trade));
    }
}
