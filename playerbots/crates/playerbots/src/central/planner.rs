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
//!    gear for whoever can wear a better piece.
//! 4. **Live**: fish, build a house, sail — by temperament.
//! 5. **Fill**: wander, rest — the always-possible tail that keeps the bot moving while the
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
    /// Earn money with a pack or the auction house.
    pub const EARN: u8 = 60;
    /// The temperament pastimes.
    pub const PASTIME: u8 = 40;
    /// The always-possible fillers.
    pub const FILLER: u8 = 20;
}

/// Hit points (percent) below which resting comes before everything.
pub const REST_HP_PCT: u8 = 35;
/// How long a failed goal keeps its low standing (the goal's own cooldown is 60 s).
pub const FAIL_TTL_SECS: u32 = 90;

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
    /// The bot's traits (from the roster).
    pub temperament: Temperament,
}

/// Whether the bot's recent failures say `kind` is not worth the queue's head right now.
pub type Fails = dyn Fn(GoalKind) -> bool;

/// The queue for `v`, best first. One intent per goal kind at most.
pub fn plan(v: &BotView, k: &Knowledge, failed: &Fails, seq: &mut u64) -> Vec<Intent> {
    let mut out = Vec::new();
    let mut seq = |kind, priority, why: &'static str| {
        *seq += 1;
        out.push(Intent {
            seq: *seq,
            kind,
            priority,
            why,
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
        seq(GoalKind::Rest, prio::REST_NOW, "hurt");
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
        );
    }
    if !quests_left || t.combat >= 0.6 || !zone_ok {
        seq(GoalKind::Grind, prio::LEVEL, "monsters of my level");
    }
    // 3. Earn. A pack carrier keeps only its trade run (the executor enforces it too; the
    //    queue does not fight it).
    if !v.pack_busy && t.merchant >= 0.5 && v.level >= k.min_pack_level {
        seq(GoalKind::TradeRun, prio::EARN, "a trade pack");
    }
    if !v.pack_busy && t.merchant >= 0.4 {
        seq(GoalKind::Auction, prio::EARN, "sell and buy at the auction");
    }
    seq(GoalKind::Gear, prio::EARN, "wear the best of my level");
    // 4. Live: the temperament pastimes.
    if !v.pack_busy && t.fisher >= 0.6 {
        seq(GoalKind::Fish, prio::PASTIME, "a good fishing spot");
    }
    if !v.pack_busy && t.homebody >= 0.6 && !v.has_house {
        seq(GoalKind::Housing, prio::PASTIME, "a house of my own");
    }
    if !v.pack_busy && t.sailor >= 0.6 && v.level >= 15 {
        seq(GoalKind::Sail, prio::PASTIME, "a trip by sea");
    }
    if !v.pack_busy && t.farmer >= 0.6 {
        seq(GoalKind::Farm, prio::PASTIME, "the crops");
    }
    // 5. Fill: what is always possible, so the queue never runs dry on a bot that is free.
    seq(GoalKind::Wander, prio::FILLER, "see the place");
    seq(GoalKind::Rest, prio::FILLER, "recover");
    // A kind that just failed goes to the tail: the goal would only cool down.
    out.sort_by_key(|i| failed(i.kind));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k() -> Knowledge {
        Knowledge {
            zones: std::collections::HashMap::new(),
            min_pack_level: 10,
            max_quest_level: 50,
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
            temperament: Temperament::NEUTRAL,
        }
    }

    fn kinds(v: &BotView, k: &Knowledge) -> Vec<GoalKind> {
        let mut seq = 0;
        plan(v, k, &|_| false, &mut seq)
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
        let q = plan(&v, &kk, &|_| false, &mut seq);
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
        let q = plan(&v, &kk, &|_| false, &mut seq);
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
        let q = plan(&v, &k(), &|g| g == GoalKind::Quest, &mut seq);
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
}
