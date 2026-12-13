//! The central reading of one bot: what it needs now, from a dossier of what the bot itself knows.
//!
//! This is the part of the "central AI" that reasons about one bot at a time. It is deliberately
//! not omniscient: everything in the [`Dossier`] comes from the bot's own state (its position,
//! gear, quest log, recent goals) and its own journal (relationships). Nothing about other bots,
//! the server's economy or zones the bot has never seen is read here, and the text produced
//! contains no more than the dossier holds.
//!
//! * **Needs.** [`needs`] turns the dossier into at most [`MAX_NEEDS`] needs, the most urgent
//!   first: recover health, rethink after a failure, better gear, progress towards the level
//!   cap, money, company of a friend. The function is pure and deterministic, so it also works
//!   without a model.
//! * **Drive.** [`bias`] turns the needs and the mood into multipliers on the goal scores, so the
//!   scorer itself (no model needed) leans towards what the bot needs: a frustrated bot calms
//!   down, a bot with poor gear looks for gear, a bot below the cap keeps questing. The strength
//!   is `[behavior] needs_drive` (0 switches it off).
//! * **Text.** [`describe`] renders the dossier and the needs as a few short lines that the
//!   director appends to its situation text (`llm.director_needs`). The model still only chooses
//!   among the options the brain offers: the central reading changes what it is told, not what
//!   it may do.
//! * **Division of labour.** The model plans goals; the brain executes them; the controllers
//!   (motion, combat, interaction, inventory) do the immediate work. None of that is repeated
//!   here.

use std::fmt::Write as _;

use smallvec::SmallVec;

use super::cmd::GoalKind;
use super::ctx::Ctx;
use super::gear::eval::{self, Fit, Tier};
use crate::journal::Relationships;

/// The level cap of the 1.2 client.
pub const LEVEL_CAP: u8 = 50;
/// Needs reported at most.
pub const MAX_NEEDS: usize = 4;
/// Below this health the first need is to recover.
const LOW_HP_PCT: u8 = 40;
/// A gear deficit ([`eval::deficit`]) from this value on is a need.
const GEAR_DEFICIT: f32 = 0.35;
/// Copper per level under which the bot counts as short of money.
const MONEY_PER_LEVEL: i64 = 2_000;
/// The level from which being short of money is a need: before it the quests pay for everything
/// and a bot that went looking for gold would not level.
const MONEY_FROM_LEVEL: u8 = 10;
/// Trust from which another character counts as a friend.
const FRIEND_TRUST: i8 = 30;

/// A character the bot trusts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Friend {
    /// Trust, -100..=100.
    pub trust: i8,
    /// Parties the two shared.
    pub shared_parties: u16,
}

/// What the bot knows about itself, as the central reading sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Dossier {
    /// Level.
    pub level: u8,
    /// Hit points in percent.
    pub hp_pct: u8,
    /// Copper.
    pub money: i64,
    /// How far the core gear slots are below the level's tier, 0 (fine) to 1 (empty); `None`
    /// while the bot does not know its equipment yet.
    pub gear_deficit: Option<f32>,
    /// Quests in progress.
    pub quests_active: usize,
    /// Quests completed.
    pub quests_done: usize,
    /// How the last goals ended.
    pub outcomes: Outcomes,
    /// How many characters the bot trusts.
    pub friends: usize,
    /// The one it trusts most.
    pub best_friend: Option<Friend>,
}

/// What a bot needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Health is low.
    Recover,
    /// Several goals in a row failed: a break and something easier.
    Break,
    /// The last goal failed.
    Rethink,
    /// The worn gear is below what the level asks.
    Gear,
    /// The level cap is not reached.
    Progress,
    /// Money is short for the level.
    Money,
    /// A trusted character could be joined.
    Company,
}

/// The needs of one bot, most urgent first.
pub type Needs = SmallVec<[Need; MAX_NEEDS]>;

impl Need {
    /// One short phrase for the situation text.
    pub fn text(self) -> &'static str {
        match self {
            Need::Recover => "recover health before anything risky",
            Need::Break => {
                "take a break and do something easier before trying the hard thing again"
            }
            Need::Rethink => "rethink the approach after the failure before trying again",
            Need::Gear => "improve the worn gear (armor and weapons)",
            Need::Progress => "keep progressing towards the level cap",
            Need::Money => "earn money",
            Need::Company => "join a trusted friend for some adventure",
        }
    }
}

/// The needs of the bot described by `d`, most urgent first, at most [`MAX_NEEDS`].
pub fn needs(d: &Dossier) -> Needs {
    let mut out = Needs::new();
    let mut add = |n: Need| {
        if out.len() < MAX_NEEDS && !out.contains(&n) {
            out.push(n);
        }
    };
    if d.hp_pct < LOW_HP_PCT {
        add(Need::Recover);
    }
    if d.outcomes.mood() == Mood::Frustrated {
        add(Need::Break);
    }
    if d.outcomes.failed_kind().is_some() {
        add(Need::Rethink);
    }
    if d.gear_deficit.is_some_and(|x| x >= GEAR_DEFICIT) {
        add(Need::Gear);
    }
    if d.level < LEVEL_CAP {
        add(Need::Progress);
    }
    if d.level >= MONEY_FROM_LEVEL && d.money < i64::from(d.level) * MONEY_PER_LEVEL {
        add(Need::Money);
    }
    if d.best_friend.is_some() {
        add(Need::Company);
    }
    out
}

/// How the bot feels about how it has been doing, from its last goals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    /// The last goals went well.
    Confident,
    /// Neither streak.
    Steady,
    /// Most of the last goals failed.
    Frustrated,
}

/// The last goals of a bot and how they ended: eight results in two bytes, plus the kind of the
/// last one. Resting and wandering are not recorded, and neither are goals that found nothing to
/// do; they say nothing about how the bot is doing.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Outcomes {
    /// Bit 0 is the latest goal, bit 1 the one before, and so on; 1 is a failure.
    failed: u8,
    /// How many of the bits mean something (at most 8).
    len: u8,
    /// The kind of the latest goal.
    last: Option<GoalKind>,
}

impl Outcomes {
    /// Goals that count for the mood.
    const WINDOW: u32 = 5;

    /// Records how a goal ended. Resting and wandering are not recorded.
    pub fn push(&mut self, kind: GoalKind, ok: bool) {
        if matches!(kind, GoalKind::Rest | GoalKind::Wander) {
            return;
        }
        self.failed = (self.failed << 1) | u8::from(!ok);
        self.len = (self.len + 1).min(8);
        self.last = Some(kind);
    }

    /// The kind of the latest goal if it failed.
    pub fn failed_kind(&self) -> Option<GoalKind> {
        if self.len > 0 && self.failed & 1 == 1 {
            self.last
        } else {
            None
        }
    }

    /// Frustrated when at least three of the last five goals failed, confident after three good
    /// ones in a row.
    pub fn mood(&self) -> Mood {
        let in_window = (self.failed & ((1 << Self::WINDOW) - 1)).count_ones();
        if in_window >= 3 {
            Mood::Frustrated
        } else if self.len >= 3 && self.failed & 0b111 == 0 {
            Mood::Confident
        } else {
            Mood::Steady
        }
    }
}

/// Goals that risk the bot's life or its standing: the ones to avoid when it needs to recover or
/// is frustrated.
const RISKY: [GoalKind; 7] = [
    GoalKind::Dungeon,
    GoalKind::Gank,
    GoalKind::Warzone,
    GoalKind::Duel,
    GoalKind::Siege,
    GoalKind::Event,
    GoalKind::TradeRun,
];
/// The goals that level a bot up. They are held back far less than the risky ones when the bot is
/// frustrated: a bot that fails its quests must not be pushed away from them for good (it would
/// never level), only slowed down.
const LEVELING: [GoalKind; 2] = [GoalKind::Quest, GoalKind::Grind];
/// Goals that are easy and quiet: what a tired or frustrated person does. Trips (`Explore`) are
/// not among them: walking far is the opposite of a break.
const CALM: [GoalKind; 5] = [
    GoalKind::Rest,
    GoalKind::Wander,
    GoalKind::Fish,
    GoalKind::Farm,
    GoalKind::Housing,
];
/// Goals that earn money without a long trip (`TradeRun` is a risky journey, not a quick earner).
const EARNING: [GoalKind; 5] = [
    GoalKind::Auction,
    GoalKind::Market,
    GoalKind::Farm,
    GoalKind::Fish,
    GoalKind::Work,
];
/// Goals that are bold: a confident bot takes them more often.
const BOLD: [GoalKind; 5] = [
    GoalKind::Dungeon,
    GoalKind::Duel,
    GoalKind::Gank,
    GoalKind::Warzone,
    GoalKind::Siege,
];

/// Multipliers on the goal scores that make the scorer lean towards what the bot needs. `failed`
/// is the kind of the last goal if it failed. `drive` (0 to 1) says how strongly: each factor `f`
/// becomes `1 + (f - 1) * drive`, so 0 changes nothing. Every factor is positive: the bias never
/// blocks a goal and never unblocks one (a score of 0 stays 0).
pub fn bias(
    needs: &[Need],
    mood: Mood,
    failed: Option<GoalKind>,
    drive: f32,
) -> [f32; GoalKind::COUNT] {
    let mut m = [1.0f32; GoalKind::COUNT];
    let mut scale = |kinds: &[GoalKind], f: f32| {
        for k in kinds {
            m[k.index()] *= f;
        }
    };
    for need in needs {
        match need {
            Need::Recover => {
                scale(&RISKY, 0.5);
                scale(&LEVELING, 0.6);
                scale(&[GoalKind::Rest], 1.5);
            }
            Need::Break => {
                scale(&RISKY, 0.4);
                scale(&LEVELING, 0.75);
                scale(&CALM, 1.6);
            }
            Need::Rethink => {
                if let Some(k) = failed {
                    scale(&[k], 0.6);
                }
            }
            Need::Gear => scale(&[GoalKind::Gear], 2.0),
            Need::Progress => {
                scale(&[GoalKind::Quest], 1.8);
                scale(&[GoalKind::Grind], 1.3);
            }
            Need::Money => scale(&EARNING, 1.4),
            Need::Company => scale(&[GoalKind::Companion, GoalKind::FieldParty], 1.5),
        }
    }
    if mood == Mood::Confident {
        scale(&BOLD, 1.2);
    }
    let drive = if drive.is_finite() {
        drive.clamp(0.0, 1.0)
    } else {
        0.0
    };
    for f in &mut m {
        *f = (1.0 + (*f - 1.0) * drive).max(0.05);
    }
    m
}

/// The friends in a journal's relationships: how many, and the one trusted most.
pub fn friends_of(rel: &Relationships) -> (usize, Option<Friend>) {
    let mut friends = rel.entries.iter().filter(|r| r.trust >= FRIEND_TRUST);
    let count = friends.clone().count();
    let best = friends.by_ref().max_by_key(|r| r.trust).map(|r| Friend {
        trust: r.trust,
        shared_parties: r.shared_parties,
    });
    (count, best)
}

/// The dossier and the needs as a few lines for the situation text (empty lines are left out).
pub fn describe(d: &Dossier) -> String {
    let mut out = String::with_capacity(320);
    if let Some(x) = d.gear_deficit {
        let _ = writeln!(
            out,
            "Gear: the core slots are {}% below what your level asks.",
            (x.clamp(0.0, 1.0) * 100.0).round() as u32
        );
    }
    let _ = writeln!(
        out,
        "Progress: {} quests in progress, {} completed{}.",
        d.quests_active,
        d.quests_done,
        if d.level >= LEVEL_CAP {
            " (level cap reached)"
        } else {
            ""
        }
    );
    match d.best_friend {
        Some(f) => {
            let _ = writeln!(
                out,
                "Friends: {} characters you trust; the closest (trust {}) shared {} parties with you.",
                d.friends, f.trust, f.shared_parties
            );
        }
        None => out.push_str("Friends: no character you trust yet.\n"),
    }
    match d.outcomes.mood() {
        Mood::Frustrated => out.push_str("Mood: frustrated, most of your last goals failed.\n"),
        Mood::Confident => out.push_str("Mood: confident, your last goals went well.\n"),
        Mood::Steady => {}
    }
    let list = needs(d);
    if list.is_empty() {
        out.push_str("Needs: nothing pressing; follow your personality.\n");
    } else {
        out.push_str("Needs now, most urgent first: ");
        for (i, n) in list.iter().enumerate() {
            if i > 0 {
                out.push_str("; ");
            }
            out.push_str(n.text());
        }
        out.push_str(".\n");
    }
    out.push_str("Use only the facts above; do not assume anything else about the world.\n");
    out
}

/// The dossier of the bot of `ctx`, read from its own state and journal only.
pub fn dossier_of(ctx: &Ctx<'_>, outcomes: Outcomes) -> Dossier {
    let st = &*ctx.state;
    let gear_deficit = (!st.equipment.is_empty()).then(|| {
        let fit = Fit::of(&ctx.persona.archetype);
        let facts = ctx.world.gear();
        let worn = super::gear::worn_of(st, st.gear.as_deref(), facts, &fit);
        eval::deficit(&worn, &Tier::of_level(st.me.level), &fit)
    });
    let (friends, best_friend) = ctx
        .hub
        .journal
        .read(ctx.persona.id, |j| friends_of(&j.relationships));
    Dossier {
        level: st.me.level,
        hp_pct: st.me.hp_pct(),
        money: st.me.money,
        gear_deficit,
        quests_active: st.quests.active.len(),
        quests_done: st.quests.completed.len(),
        outcomes,
        friends,
        best_friend,
    }
}

/// The lines the director appends to its situation text for the bot of `ctx`.
pub fn text(ctx: &Ctx<'_>, outcomes: Outcomes) -> String {
    describe(&dossier_of(ctx, outcomes))
}

/// The needs of the bot of `ctx`, read from its own state and journal only.
pub fn needs_of(ctx: &Ctx<'_>, outcomes: Outcomes) -> Needs {
    needs(&dossier_of(ctx, outcomes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcomes(list: &[(GoalKind, bool)]) -> Outcomes {
        let mut o = Outcomes::default();
        for &(k, ok) in list {
            o.push(k, ok);
        }
        o
    }

    fn base(list: &[(GoalKind, bool)]) -> Dossier {
        Dossier {
            level: 20,
            hp_pct: 100,
            money: 1_000_000,
            gear_deficit: Some(0.0),
            quests_active: 3,
            quests_done: 40,
            outcomes: outcomes(list),
            friends: 0,
            best_friend: None,
        }
    }

    #[test]
    fn a_healthy_leveling_bot_needs_to_progress() {
        let d = base(&[]);
        assert_eq!(needs(&d).as_slice(), &[Need::Progress]);
    }

    #[test]
    fn low_health_comes_first_then_the_failure() {
        let d = Dossier {
            hp_pct: 20,
            ..base(&[(GoalKind::Quest, true), (GoalKind::Grind, false)])
        };
        assert_eq!(
            needs(&d).as_slice(),
            &[Need::Recover, Need::Rethink, Need::Progress]
        );
    }

    #[test]
    fn a_lost_fight_means_rethinking_before_going_again() {
        let d = base(&[(GoalKind::Duel, false)]);
        let n = needs(&d);
        assert_eq!(n[0], Need::Rethink);
        assert_eq!(d.outcomes.failed_kind(), Some(GoalKind::Duel));
    }

    #[test]
    fn a_capped_bot_with_poor_gear_needs_gear_not_progress() {
        let d = Dossier {
            level: LEVEL_CAP,
            gear_deficit: Some(0.6),
            ..base(&[])
        };
        let n = needs(&d);
        assert_eq!(n.as_slice(), &[Need::Gear]);
        assert!(describe(&d).contains("level cap reached"));
    }

    #[test]
    fn a_weak_gear_leveler_keeps_progressing_and_improves_gear() {
        let d = Dossier {
            level: 12,
            gear_deficit: Some(0.5),
            ..base(&[])
        };
        assert_eq!(needs(&d).as_slice(), &[Need::Gear, Need::Progress]);
    }

    #[test]
    fn a_trusted_friend_is_a_need_for_company() {
        let d = Dossier {
            friends: 1,
            best_friend: Some(Friend {
                trust: 55,
                shared_parties: 4,
            }),
            ..base(&[])
        };
        let n = needs(&d);
        assert_eq!(n.as_slice(), &[Need::Progress, Need::Company]);
        assert!(describe(&d).contains("trust 55"));
    }

    #[test]
    fn short_money_is_a_need_and_the_list_is_capped() {
        let d = Dossier {
            hp_pct: 10,
            money: 0,
            gear_deficit: Some(0.9),
            best_friend: Some(Friend {
                trust: 90,
                shared_parties: 9,
            }),
            ..base(&[(GoalKind::Quest, false)])
        };
        let n = needs(&d);
        assert_eq!(n.len(), MAX_NEEDS);
        assert_eq!(n[0], Need::Recover);
        assert!(!n.contains(&Need::Company));
    }

    #[test]
    fn nothing_pressing_says_so_and_unknown_gear_is_not_invented() {
        let d = Dossier {
            level: LEVEL_CAP,
            gear_deficit: None,
            ..base(&[])
        };
        assert!(needs(&d).is_empty());
        let text = describe(&d);
        assert!(text.contains("nothing pressing"));
        assert!(!text.contains("Gear:"), "{text}");
        assert!(text.contains("Use only the facts above"));
    }

    #[test]
    fn repeated_failures_make_the_bot_frustrated_and_ask_for_a_break() {
        let d = base(&[
            (GoalKind::Quest, true),
            (GoalKind::Grind, false),
            (GoalKind::Quest, false),
            (GoalKind::Grind, false),
        ]);
        assert_eq!(d.outcomes.mood(), Mood::Frustrated);
        assert_eq!(
            needs(&d).as_slice(),
            &[Need::Break, Need::Rethink, Need::Progress]
        );
        assert!(describe(&d).contains("Mood: frustrated"));
    }

    #[test]
    fn three_good_goals_in_a_row_are_confidence_and_old_failures_fade() {
        let o = outcomes(&[
            (GoalKind::Grind, false),
            (GoalKind::Grind, false),
            (GoalKind::Grind, false),
            (GoalKind::Quest, true),
            (GoalKind::Quest, true),
            (GoalKind::Quest, true),
        ]);
        assert_eq!(o.mood(), Mood::Confident);
        assert_eq!(
            outcomes(&[(GoalKind::Grind, true), (GoalKind::Grind, true)]).mood(),
            Mood::Steady
        );
        assert_eq!(Outcomes::default().mood(), Mood::Steady);
    }

    #[test]
    fn resting_and_wandering_do_not_count_and_eight_results_are_kept() {
        let mut o = Outcomes::default();
        o.push(GoalKind::Quest, false);
        for _ in 0..10 {
            o.push(GoalKind::Rest, true);
            o.push(GoalKind::Wander, true);
        }
        assert_eq!(o.failed_kind(), Some(GoalKind::Quest));
        for _ in 0..20 {
            o.push(GoalKind::Grind, true);
        }
        assert_eq!(o.failed_kind(), None);
        assert_eq!(o.mood(), Mood::Confident);
    }

    #[test]
    fn the_bias_leans_towards_needs_and_never_blocks_or_unblocks() {
        let b = bias(&[Need::Break, Need::Gear], Mood::Steady, None, 1.0);
        assert!(b[GoalKind::Grind.index()] < 1.0);
        assert!(b[GoalKind::Rest.index()] > 1.0);
        assert!(b[GoalKind::Gear.index()] > 1.0);
        assert!(b.iter().all(|&f| f.is_finite() && f > 0.0));
        // a score of 0 times any factor stays 0
        assert_eq!(0.0 * b[GoalKind::Gear.index()], 0.0);
    }

    #[test]
    fn a_bot_below_the_money_level_does_not_go_looking_for_gold() {
        let d = Dossier {
            level: MONEY_FROM_LEVEL - 1,
            money: 0,
            ..base(&[])
        };
        assert_eq!(needs(&d).as_slice(), &[Need::Progress]);
        let d = Dossier {
            level: MONEY_FROM_LEVEL,
            money: 0,
            ..base(&[])
        };
        assert_eq!(needs(&d).as_slice(), &[Need::Progress, Need::Money]);
    }

    #[test]
    fn a_frustrated_or_broke_bot_is_never_pushed_away_from_leveling_or_sent_travelling() {
        let all = [Need::Recover, Need::Break, Need::Rethink, Need::Money];
        let b = bias(&all, Mood::Frustrated, Some(GoalKind::Quest), 1.0);
        // leveling keeps a real weight next to the quiet goals
        assert!(b[GoalKind::Quest.index()] >= 0.75 * 0.6 * 0.6 - 1e-6);
        let b = bias(&[Need::Break], Mood::Frustrated, None, 1.0);
        assert!(b[GoalKind::Quest.index()] >= 0.75 - 1e-6);
        assert!(b[GoalKind::Grind.index()] >= 0.75 - 1e-6);
        // no travelling goal is raised by a break or by a lack of money
        for need in [Need::Break, Need::Money] {
            let b = bias(&[need], Mood::Steady, None, 1.0);
            for g in [GoalKind::Explore, GoalKind::TradeRun, GoalKind::Delivery] {
                assert!(b[g.index()] <= 1.0, "{need:?} raises {g:?}");
            }
        }
    }

    #[test]
    fn leveling_outweighs_earning_for_a_bot_below_the_cap() {
        let b = bias(&[Need::Progress, Need::Money], Mood::Steady, None, 1.0);
        let best_earner = EARNING.iter().map(|g| b[g.index()]).fold(0.0, f32::max);
        assert!(b[GoalKind::Quest.index()] > best_earner);
    }

    #[test]
    fn the_drive_scales_the_bias_and_zero_switches_it_off() {
        let needs = [Need::Break, Need::Progress, Need::Money];
        let full = bias(&needs, Mood::Confident, Some(GoalKind::Quest), 1.0);
        let half = bias(&needs, Mood::Confident, Some(GoalKind::Quest), 0.5);
        let off = bias(&needs, Mood::Confident, Some(GoalKind::Quest), 0.0);
        assert!(off.iter().all(|&f| f == 1.0));
        for g in GoalKind::ALL {
            let (f, h) = (full[g.index()], half[g.index()]);
            assert!((h - (1.0 + (f - 1.0) * 0.5)).abs() < 1e-5 || f <= 0.05);
        }
        let nan = bias(&needs, Mood::Steady, None, f32::NAN);
        assert!(nan.iter().all(|&f| f == 1.0));
    }

    #[test]
    fn a_failed_goal_is_less_likely_again_and_a_confident_bot_is_bolder() {
        let b = bias(&[Need::Rethink], Mood::Confident, Some(GoalKind::Duel), 1.0);
        assert!(b[GoalKind::Duel.index()] < b[GoalKind::Dungeon.index()]);
        assert!(b[GoalKind::Dungeon.index()] > 1.0);
        assert_eq!(b[GoalKind::Quest.index()], 1.0);
    }

    #[test]
    fn friends_are_counted_from_the_relationships() {
        let mut rel = Relationships::default();
        rel.update(10, |r| r.change_trust(60));
        rel.update(11, |r| r.change_trust(35));
        rel.update(12, |r| r.change_trust(-40));
        let (count, best) = friends_of(&rel);
        assert_eq!(count, 2);
        assert_eq!(best.map(|f| f.trust), Some(60));
        assert_eq!(friends_of(&Relationships::default()), (0, None));
    }
}
