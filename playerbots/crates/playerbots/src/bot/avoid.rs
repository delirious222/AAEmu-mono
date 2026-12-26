//! Targets a bot gave up on and should leave alone for a good while, and monsters a travelling
//! bot walks around.
//!
//! A monster the bot could not hurt (it stands on a ledge, behind a wall, evades, or every cast at
//! it is refused for a missing line of sight) must not be picked again the moment a short ignore
//! timer runs out: the bot would stand next to it, fighting nothing, for minutes. [`Avoid`] keeps
//! two bounded lists in [`BotState`](super::state::BotState): single units (by object id) and
//! whole kinds (by NPC template, after repeated failures against that kind). The kind rule is
//! graded ([`Avoid::penalty`]): one strike deprioritizes the kind, [`KIND_STRIKES`] strikes
//! avoid it for [`KIND_AVOID_MS`], and then a decay tail of [`KIND_DECAY_MS`] at reduced
//! weight lets the bot try it again instead of forgetting it or ignoring it forever. The grind
//! goal and the quest goal both read it when they choose a monster.
//!
//! [`Avoid::route_detour`] is the travel rule: a bot on its way somewhere takes a waypoint
//! beside a monster far above its level whose aggro radius the straight line crosses, instead
//! of walking through its pack. Every danger in lookahead is considered (a waypoint that
//! clears one monster but walks into another is not taken), a waypoint that worked before
//! for the same destination is remembered, and a danger up to [`DETOUR_EXTRA_M`] past the
//! lookahead still counts, so a monster just past the edge is not walked into. The waypoint
//! is kept for one trip ([`DETOUR_LIFE_MS`]), so the detour cannot become a loop.

use smallvec::SmallVec;

/// A unit that could not be reached is left alone this long.
pub const UNREACHABLE_MS: u64 = 600_000;
/// Failures against one kind within [`KIND_WINDOW_MS`] after which the whole kind is avoided.
pub const KIND_STRIKES: u8 = 2;
/// Strikes older than this are forgotten.
pub const KIND_WINDOW_MS: u64 = 600_000;
/// A kind that earned its strikes is avoided this long.
pub const KIND_AVOID_MS: u64 = 600_000;
/// After the avoidance, a kind is tried again at reduced weight ([`Avoid::penalty`]) this long,
/// then fully forgotten: the decay, so an old pattern does not linger forever.
pub const KIND_DECAY_MS: u64 = 600_000;
/// Most units remembered.
const MAX_OBJS: usize = 8;
/// Most kinds remembered.
const MAX_KINDS: usize = 4;
/// A travel detour is used this long at most (it cannot become a loop).
pub const DETOUR_LIFE_MS: u64 = 30_000;
/// The detour waypoint counts as reached this close.
pub const DETOUR_ARRIVE_M: f32 = 8.0;
/// The detour keeps this much more than the aggro radius free (metres).
const DETOUR_MARGIN_M: f32 = 8.0;
/// A danger this far (metres) past the lookahead still counts: a monster just past the
/// edge of the lookahead is not walked into.
pub const DETOUR_EXTRA_M: f32 = 50.0;
/// Most destinations with a remembered working detour.
const MAX_GOOD_DETOURS: usize = 4;

/// A spawn a travelling bot should keep out of: where it stands and how strong it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Danger {
    /// Position.
    pub x: f32,
    /// Position.
    pub y: f32,
    /// Level of the monster.
    pub level: u8,
}

/// How much a travel detour keeps clear (`[survival] travel_*`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RouteLimits {
    /// Monsters more than this many levels above the bot are dangerous.
    pub gap: u8,
    /// The aggro radius kept free (metres).
    pub aggro_m: f32,
    /// Nothing farther ahead than this is looked at (metres).
    pub lookahead_m: f32,
}

/// A waypoint around a danger, for the trip to `dest`.
#[derive(Debug, Clone, Copy)]
struct Detour {
    dest: (f32, f32),
    via: (f32, f32),
    until_ms: u64,
}

/// A waypoint that was reached on a trip to `dest`: the side that worked, remembered so
/// the next trip to the same destination prefers it over a fresh guess.
#[derive(Debug, Clone, Copy)]
struct GoodDetour {
    dest: (f32, f32),
    via: (f32, f32),
}

#[derive(Debug, Clone, Copy)]
struct Kind {
    template: u32,
    strikes: u8,
    /// End of the strike window, or of the avoidance once the strikes are in.
    until_ms: u64,
    /// End of the reduced-weight decay tail after an avoidance (0 when never avoided).
    decay_until_ms: u64,
}

/// What a bot avoids. See the module docs.
#[derive(Debug, Default, Clone)]
pub struct Avoid {
    objs: SmallVec<[(u32, u64); MAX_OBJS]>,
    kinds: SmallVec<[Kind; MAX_KINDS]>,
    detour: Option<Detour>,
    /// Detours that were reached, per destination (the side that worked).
    good: SmallVec<[GoodDetour; MAX_GOOD_DETOURS]>,
}

impl Avoid {
    /// Leaves unit `obj` alone until `until_ms`.
    pub fn ignore_obj(&mut self, obj: u32, until_ms: u64) {
        if let Some(e) = self.objs.iter_mut().find(|e| e.0 == obj) {
            e.1 = e.1.max(until_ms);
            return;
        }
        if self.objs.len() >= MAX_OBJS {
            // the one that expires first goes first
            if let Some(i) = self
                .objs
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.1)
                .map(|(i, _)| i)
            {
                self.objs.remove(i);
            }
        }
        self.objs.push((obj, until_ms));
    }

    /// Whether unit `obj` is left alone at `now_ms`.
    pub fn ignores(&self, obj: u32, now_ms: u64) -> bool {
        self.objs.iter().any(|e| e.0 == obj && now_ms < e.1)
    }

    /// The bot could not reach a monster of `template`: the second strike inside the window makes
    /// the bot avoid the whole kind. Returns whether the kind is avoided now. A strike after the
    /// window or the avoidance ran out starts fresh: the decay tail does not count towards it.
    pub fn strike(&mut self, template: u32, now_ms: u64) -> bool {
        self.kinds
            .retain(|k| now_ms < k.until_ms.max(k.decay_until_ms));
        let i = match self.kinds.iter().position(|k| k.template == template) {
            Some(i) => i,
            None => {
                if self.kinds.len() >= MAX_KINDS {
                    self.kinds.remove(0);
                }
                self.kinds.push(Kind {
                    template,
                    strikes: 0,
                    until_ms: now_ms + KIND_WINDOW_MS,
                    decay_until_ms: 0,
                });
                self.kinds.len() - 1
            }
        };
        let k = &mut self.kinds[i];
        if now_ms >= k.until_ms {
            // window or avoidance expired: this strike is a new first one
            k.strikes = 0;
            k.until_ms = now_ms + KIND_WINDOW_MS;
            k.decay_until_ms = 0;
        }
        k.strikes = k.strikes.saturating_add(1);
        if k.strikes >= KIND_STRIKES {
            k.until_ms = now_ms + KIND_AVOID_MS;
            k.decay_until_ms = k.until_ms + KIND_DECAY_MS;
        }
        k.strikes >= KIND_STRIKES
    }

    /// Whether monsters of `template` are avoided at `now_ms`.
    pub fn avoids_kind(&self, template: u32, now_ms: u64) -> bool {
        self.kinds
            .iter()
            .any(|k| k.template == template && k.strikes >= KIND_STRIKES && now_ms < k.until_ms)
    }

    /// How much a monster of `template` counts at `now_ms`, graded: `0.0` while hard-avoided,
    /// `0.5` on a single strike inside the window, `0.75` in the decay tail after an avoidance,
    /// `1.0` otherwise (no record, or fully decayed). Pickers multiply or deprioritize by
    /// this instead of skipping on the first failure.
    pub fn penalty(&self, template: u32, now_ms: u64) -> f32 {
        let Some(k) = self.kinds.iter().find(|k| k.template == template) else {
            return 1.0;
        };
        if k.strikes >= KIND_STRIKES && now_ms < k.until_ms {
            0.0
        } else if k.strikes >= KIND_STRIKES && now_ms < k.decay_until_ms {
            0.75
        } else if k.strikes >= 1 && now_ms < k.until_ms {
            0.5
        } else {
            1.0
        }
    }

    /// Whether a monster `obj` of `template` should not be picked at `now_ms`.
    pub fn skips(&self, obj: u32, template: u32, now_ms: u64) -> bool {
        self.ignores(obj, now_ms) || self.avoids_kind(template, now_ms)
    }

    /// The waypoint of the trip to `dest` when a monster more than `gap` levels above
    /// `own_level` stands within `aggro_m` of the straight line and less than
    /// `lookahead_m` + [`DETOUR_EXTRA_M`] ahead: a point beside the monster, beyond
    /// its aggro radius, that also clears every other danger in lookahead. A waypoint
    /// reached before for the same destination is preferred while it still clears
    /// them. The waypoint of the trip in progress wins until it is reached or
    /// [`DETOUR_LIFE_MS`] runs out; a new trip drops it.
    pub fn route_detour(
        &mut self,
        now_ms: u64,
        from: (f32, f32),
        dest: (f32, f32),
        dangers: &[Danger],
        own_level: u8,
        limits: RouteLimits,
    ) -> Option<(f32, f32)> {
        if let Some(d) = self.detour {
            let same_trip = (d.dest.0 - dest.0).abs() <= 2.0 && (d.dest.1 - dest.1).abs() <= 2.0;
            if now_ms >= d.until_ms || !same_trip {
                self.detour = None;
                if now_ms >= d.until_ms {
                    // ran out unused: the side did not work, do not remember it
                    self.forget_good(d.dest);
                }
            } else if dist(from, d.via) > DETOUR_ARRIVE_M {
                return Some(d.via);
            } else {
                self.detour = None;
                self.remember_good(d.dest, d.via);
            }
        }
        if limits.aggro_m <= 0.0 {
            return None;
        }
        let (dx, dy) = (dest.0 - from.0, dest.1 - from.1);
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1.0 {
            return None;
        }
        let (ux, uy) = (dx / len, dy / len);
        let reach = (limits.lookahead_m + DETOUR_EXTRA_M).min(len);
        // dangers ahead of the line, nearest first: these are all checked against a
        // waypoint, even ones the straight line itself does not cross
        let mut ahead: Vec<(f32, Danger)> = dangers
            .iter()
            .filter(|d| d.level > own_level.saturating_add(limits.gap))
            .filter_map(|d| {
                let along = (d.x - from.0) * ux + (d.y - from.1) * uy;
                (along > 0.0 && along <= reach).then_some((along, *d))
            })
            .collect();
        ahead.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        // only a danger the straight line crosses (within the aggro radius) asks for
        // a detour at all
        let threat: Vec<(f32, Danger)> = ahead
            .iter()
            .filter(|(along, d)| {
                let off = (d.x - from.0) * -uy + (d.y - from.1) * ux;
                *along > 0.0 && off.abs() <= limits.aggro_m
            })
            .copied()
            .collect();
        if threat.is_empty() {
            return None;
        }
        let clears_all = |via: (f32, f32)| {
            ahead
                .iter()
                .all(|(_, d)| dist(via, (d.x, d.y)) > limits.aggro_m)
        };
        // the side that worked for this destination before, while it still clears them
        if let Some(via) = self.good_for(dest) {
            if clears_all(via) {
                self.detour = Some(Detour {
                    dest,
                    via,
                    until_ms: now_ms + DETOUR_LIFE_MS,
                });
                return Some(via);
            }
        }
        let clear = limits.aggro_m + DETOUR_MARGIN_M;
        let mut best: Option<(f32, (f32, f32))> = None;
        for (along, _) in &threat {
            for side in [-1.0f32, 1.0] {
                let via = (
                    from.0 + ux * along + -uy * side * clear,
                    from.1 + uy * along + ux * side * clear,
                );
                if !clears_all(via) {
                    continue;
                }
                let extra = dist(from, via) + dist(via, dest);
                if best.is_none_or(|b| extra < b.0) {
                    best = Some((extra, via));
                }
            }
        }
        let via = match best {
            Some((_, via)) => via,
            None => {
                // no side clears every danger: the nearest one, on the far side of it
                let (along, d) = threat[0];
                let side = if (d.x - from.0) * -uy + (d.y - from.1) * ux >= 0.0 {
                    -1.0
                } else {
                    1.0
                };
                (
                    from.0 + ux * along + -uy * side * clear,
                    from.1 + uy * along + ux * side * clear,
                )
            }
        };
        self.detour = Some(Detour {
            dest,
            via,
            until_ms: now_ms + DETOUR_LIFE_MS,
        });
        Some(via)
    }

    /// The remembered working waypoint for `dest`, if any.
    fn good_for(&self, dest: (f32, f32)) -> Option<(f32, f32)> {
        self.good
            .iter()
            .find(|g| (g.dest.0 - dest.0).abs() <= 2.0 && (g.dest.1 - dest.1).abs() <= 2.0)
            .map(|g| g.via)
    }

    /// Remembers that `via` worked for `dest`.
    fn remember_good(&mut self, dest: (f32, f32), via: (f32, f32)) {
        if let Some(g) = self
            .good
            .iter_mut()
            .find(|g| (g.dest.0 - dest.0).abs() <= 2.0 && (g.dest.1 - dest.1).abs() <= 2.0)
        {
            g.via = via;
            return;
        }
        if self.good.len() >= MAX_GOOD_DETOURS {
            self.good.remove(0);
        }
        self.good.push(GoodDetour { dest, via });
    }

    /// Forgets the remembered waypoint for `dest` (it ran out unused).
    fn forget_good(&mut self, dest: (f32, f32)) {
        self.good
            .retain(|g| (g.dest.0 - dest.0).abs() > 2.0 || (g.dest.1 - dest.1).abs() > 2.0);
    }
}

/// Distance between two horizontal points.
fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(aggro_m: f32, lookahead_m: f32) -> RouteLimits {
        RouteLimits {
            gap: 4,
            aggro_m,
            lookahead_m,
        }
    }

    #[test]
    fn an_unreachable_unit_is_left_alone_until_its_time_is_up() {
        let mut a = Avoid::default();
        a.ignore_obj(7, 10_000);
        assert!(a.ignores(7, 9_999) && !a.ignores(7, 10_000));
        assert!(!a.ignores(8, 0));
        // a longer ignore wins, a shorter one does not shorten it
        a.ignore_obj(7, 20_000);
        a.ignore_obj(7, 12_000);
        assert!(a.ignores(7, 19_999));
    }

    #[test]
    fn units_are_bounded_and_the_oldest_ignore_goes_first() {
        let mut a = Avoid::default();
        for i in 0..20u32 {
            a.ignore_obj(i, 1_000 + u64::from(i));
        }
        assert_eq!(a.objs.len(), MAX_OBJS);
        assert!(a.ignores(19, 0), "the newest stays");
        assert!(!a.ignores(0, 0), "the one that expired first went");
    }

    #[test]
    fn the_second_strike_avoids_the_whole_kind_for_a_while() {
        let mut a = Avoid::default();
        assert!(!a.strike(55, 1_000), "one failure is bad luck");
        assert!(!a.avoids_kind(55, 1_000));
        assert!(a.strike(55, 5_000), "two are a pattern");
        assert!(a.avoids_kind(55, 5_001));
        assert!(a.skips(1, 55, 5_001), "any unit of that kind is skipped");
        assert!(!a.skips(1, 56, 5_001));
        assert!(
            !a.avoids_kind(55, 5_000 + KIND_AVOID_MS),
            "the avoidance runs out"
        );
    }

    #[test]
    fn a_higher_level_monster_on_the_way_gets_a_detour_beside_it() {
        let mut a = Avoid::default();
        let danger = Danger {
            x: 50.0,
            y: 0.0,
            level: 30,
        };
        // 20 levels above: the line passes through its aggro radius
        let via = a
            .route_detour(
                1_000,
                (0.0, 0.0),
                (100.0, 0.0),
                &[danger],
                10,
                limits(15.0, 60.0),
            )
            .expect("a detour");
        assert!(dist(via, (danger.x, danger.y)) > 15.0, "{via:?}");
        assert!(via.0 > 40.0 && via.0 < 60.0, "beside it: {via:?}");
        // the waypoint is kept for this trip
        assert_eq!(
            a.route_detour(
                2_000,
                (10.0, 0.0),
                (100.0, 0.0),
                &[danger],
                10,
                limits(15.0, 60.0)
            ),
            Some(via)
        );
        // reached: the way to the destination goes on
        let at_via = (via.0, via.1);
        assert_eq!(
            a.route_detour(
                3_000,
                at_via,
                (100.0, 0.0),
                &[danger],
                10,
                limits(15.0, 60.0)
            ),
            None
        );
    }

    #[test]
    fn a_fair_monster_a_far_one_or_one_behind_is_no_reason_to_detour() {
        let mut a = Avoid::default();
        let fair = Danger {
            x: 50.0,
            y: 0.0,
            level: 11,
        };
        assert_eq!(
            a.route_detour(
                1_000,
                (0.0, 0.0),
                (100.0, 0.0),
                &[fair],
                10,
                limits(15.0, 60.0)
            ),
            None,
            "within the level gap"
        );
        let beside = Danger {
            x: 50.0,
            y: 40.0,
            level: 40,
        };
        assert_eq!(
            a.route_detour(
                1_000,
                (0.0, 0.0),
                (100.0, 0.0),
                &[beside],
                10,
                limits(15.0, 60.0)
            ),
            None,
            "outside the aggro radius"
        );
        let behind = Danger {
            x: -50.0,
            y: 0.0,
            level: 40,
        };
        assert_eq!(
            a.route_detour(
                1_000,
                (0.0, 0.0),
                (100.0, 0.0),
                &[behind],
                10,
                limits(15.0, 60.0)
            ),
            None,
            "behind the bot"
        );
        let far_ahead = Danger {
            x: 150.0,
            y: 0.0,
            level: 40,
        };
        assert_eq!(
            a.route_detour(
                1_000,
                (0.0, 0.0),
                (200.0, 0.0),
                &[far_ahead],
                10,
                limits(15.0, 60.0)
            ),
            None,
            "beyond the lookahead"
        );
    }

    #[test]
    fn a_detour_expires_and_a_new_trip_drops_it() {
        let mut a = Avoid::default();
        let danger = Danger {
            x: 50.0,
            y: 0.0,
            level: 30,
        };
        assert!(a
            .route_detour(
                1_000,
                (0.0, 0.0),
                (100.0, 0.0),
                &[danger],
                10,
                limits(15.0, 60.0)
            )
            .is_some());
        // another destination: the old waypoint is dropped, this line needs none
        let other_danger = Danger {
            x: 50.0,
            y: 40.0,
            level: 30,
        };
        assert_eq!(
            a.route_detour(
                2_000,
                (0.0, 0.0),
                (100.0, 50.0),
                &[other_danger],
                10,
                limits(5.0, 60.0)
            ),
            None
        );
        // the same trip after its life time asks afresh (and gets a fresh waypoint)
        let via = a
            .route_detour(
                1_000,
                (0.0, 0.0),
                (100.0, 0.0),
                &[danger],
                10,
                limits(15.0, 60.0),
            )
            .unwrap();
        assert_eq!(
            a.route_detour(
                1_000 + DETOUR_LIFE_MS,
                (0.0, 0.0),
                (100.0, 0.0),
                &[danger],
                10,
                limits(15.0, 60.0)
            ),
            Some(via),
            "an expired detour is made again for the same danger"
        );
    }

    #[test]
    fn a_waypoint_that_clears_one_danger_but_not_the_next_is_not_taken() {
        let mut a = Avoid::default();
        // two monsters at the same point of the line, one on each side: the waypoint
        // on the far side of the first would walk straight into the second
        let first = Danger {
            x: 50.0,
            y: 5.0,
            level: 30,
        };
        let second = Danger {
            x: 50.0,
            y: -20.0,
            level: 30,
        };
        let via = a
            .route_detour(
                1_000,
                (0.0, 0.0),
                (100.0, 0.0),
                &[first, second],
                10,
                limits(15.0, 60.0),
            )
            .expect("a detour");
        assert!(dist(via, (first.x, first.y)) > 15.0, "{via:?}");
        assert!(dist(via, (second.x, second.y)) > 15.0, "{via:?}");
        assert!(via.1 > 0.0, "on the far side of both: {via:?}");
    }

    #[test]
    fn a_danger_just_past_the_lookahead_still_gets_a_detour() {
        let mut a = Avoid::default();
        // 50 m past the lookahead of 60: inside the grace band, not walked into
        let danger = Danger {
            x: 110.0,
            y: 0.0,
            level: 15,
        }; // past the level gap
        let via = a
            .route_detour(
                1_000,
                (0.0, 0.0),
                (200.0, 0.0),
                &[danger],
                10,
                limits(15.0, 60.0),
            )
            .expect("a detour");
        assert!(dist(via, (danger.x, danger.y)) > 15.0, "{via:?}");
        // past the grace band: no detour
        let mut fresh = Avoid::default();
        let far = Danger {
            x: 150.0,
            y: 0.0,
            level: 30,
        };
        assert_eq!(
            fresh.route_detour(
                1_000,
                (0.0, 0.0),
                (200.0, 0.0),
                &[far],
                10,
                limits(15.0, 60.0)
            ),
            None
        );
    }

    #[test]
    fn a_reached_detour_is_remembered_for_the_same_destination() {
        let mut a = Avoid::default();
        // first, two dangers force the +y side
        let first = Danger {
            x: 50.0,
            y: 0.0,
            level: 30,
        };
        let second = Danger {
            x: 50.0,
            y: -20.0,
            level: 30,
        };
        let via = a
            .route_detour(
                1_000,
                (0.0, 0.0),
                (100.0, 0.0),
                &[first, second],
                10,
                limits(15.0, 60.0),
            )
            .expect("a detour");
        assert!(via.1 > 0.0, "{via:?}");
        // reached: the way goes on, and the side is remembered
        assert_eq!(
            a.route_detour(2_000, via, (100.0, 0.0), &[first], 10, limits(15.0, 60.0)),
            None
        );
        // a fresh trip with only the first danger would guess the -y side (first
        // candidate); the remembered +y side wins
        let again = a
            .route_detour(
                3_000,
                (0.0, 0.0),
                (100.0, 0.0),
                &[first],
                10,
                limits(15.0, 60.0),
            )
            .expect("a detour");
        assert_eq!(again, via, "the side that worked is remembered");
    }

    #[test]
    fn strikes_are_graded_and_decay_after_the_avoidance() {
        let mut a = Avoid::default();
        assert_eq!(a.penalty(55, 0), 1.0, "no record is neutral");
        assert!(!a.strike(55, 0));
        assert_eq!(a.penalty(55, 1), 0.5, "one strike only deprioritizes");
        assert!(!a.avoids_kind(55, 1));
        assert!(!a.skips(1, 55, 1), "not skipped yet");
        assert!(a.strike(55, 1000));
        assert_eq!(a.penalty(55, 1001), 0.0, "two strikes hard-avoid");
        assert!(a.avoids_kind(55, 1001));
        // avoid runs out: decay tail at reduced weight, not a hard skip
        let after_avoid = 1000 + KIND_AVOID_MS + 1;
        assert_eq!(a.penalty(55, after_avoid), 0.75);
        assert!(!a.avoids_kind(55, after_avoid));
        assert!(!a.skips(1, 55, after_avoid));
        // decay runs out: neutral again
        assert_eq!(a.penalty(55, after_avoid + KIND_DECAY_MS), 1.0);
        // a strike inside the decay tail starts fresh, not a re-avoidance
        let mut b = Avoid::default();
        b.strike(77, 0);
        b.strike(77, 1000);
        assert!(!b.strike(77, 1000 + KIND_AVOID_MS + 1));
        assert_eq!(b.penalty(77, 1000 + KIND_AVOID_MS + 2), 0.5);
    }

    #[test]
    fn strikes_expire_and_kinds_are_bounded() {
        let mut a = Avoid::default();
        a.strike(1, 0);
        assert!(
            !a.strike(1, KIND_WINDOW_MS + 1),
            "an old strike does not count"
        );
        for t in 100..120u32 {
            a.strike(t, 10);
        }
        assert!(a.kinds.len() <= MAX_KINDS);
    }
}
