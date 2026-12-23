//! The `learning` section of the journal: what a bot learned from fighting, from zones and
//! from grind spawns, kept between runs so a restart does not forget what worked.
//!
//! * **Monsters** ([`MonsterStats`]): per NPC template, kills, deaths the bot died to, fights
//!   it gave up, and the HP it lost and the time it took on average. [`Learning::monster_preference`]
//!   turns that into a bounded additive score adjustment for target picking: proven kills raise
//!   a monster's score, deaths lower it.
//! * **Zones** ([`ZoneStats`]): per zone key, visits, quests completed there, deaths, and the
//!   levels the bot entered at. [`crate::bot::central::learned_bias`] leans goal scores away
//!   from dangerous zones and towards zones with a good quest record.
//! * **Grind routes** ([`RouteStats`]): per spawn cell (20 m, like the grind goal's searched
//!   spots), visits, kills and empty arrivals. A cell found empty too often with no kill is a
//!   dead spawn the grind goal does not walk to again.
//!
//! Every list is bounded (see the `MAX_*` constants) and evicts the entry with the least
//! evidence when full, so the file stays small. All fields have serde defaults, so a journal
//! written by an older build loads.

use serde::{Deserialize, Serialize};

/// Monster templates kept at most.
pub const MAX_MONSTERS: usize = 64;
/// Zones kept at most.
pub const MAX_ZONES: usize = 32;
/// Grind spawn cells kept at most.
pub const MAX_ROUTES: usize = 32;

/// Attempts before a monster's record says anything: fewer than this is luck, not learning.
const MIN_EVIDENCE: u32 = 3;

/// What the bot learned about one NPC template.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonsterStats {
    /// The NPC template.
    pub template: u32,
    /// Kills of this template.
    pub kills: u32,
    /// Times the bot died fighting this template.
    pub deaths: u32,
    /// Fights against this template the bot gave up (lost, or out of reach).
    pub failures: u32,
    /// Hit points percent lost across all kills (summed, for [`Self::avg_hp_lost`]).
    pub hp_lost_sum: u32,
    /// Milliseconds spent across all kills (summed, for [`Self::avg_time_ms`]).
    pub time_ms_sum: u64,
}

impl MonsterStats {
    /// Fights against this template that ended one way or another.
    pub fn attempts(&self) -> u32 {
        self.kills
            .saturating_add(self.deaths)
            .saturating_add(self.failures)
    }

    /// Average hit points percent lost per kill, 0 when there is no kill yet.
    pub fn avg_hp_lost(&self) -> f32 {
        if self.kills == 0 {
            0.0
        } else {
            self.hp_lost_sum as f32 / self.kills as f32
        }
    }

    /// Average fight length in milliseconds per kill, 0 when there is no kill yet.
    pub fn avg_time_ms(&self) -> f32 {
        if self.kills == 0 {
            0.0
        } else {
            self.time_ms_sum as f32 / self.kills as f32
        }
    }

    /// Additive adjustment to a target's score from this record: 0 with too little evidence,
    /// up to +1.5 for a monster the bot kills cheaply and often, down to -2.0 for one that
    /// kills the bot. Deaths cost extra beyond the success rate, and fights that cost a lot
    /// of hit points cost a little more.
    pub fn preference(&self) -> f32 {
        let attempts = self.attempts();
        if attempts < MIN_EVIDENCE {
            return 0.0;
        }
        // Smoothed success rate (a prior of one kill and one failure): 0.5 is neutral.
        let success = (self.kills as f32 + 1.0) / (attempts as f32 + 2.0);
        let mut p = (success - 0.5) * 3.0 - self.deaths as f32 * 0.3;
        if self.avg_hp_lost() > 40.0 {
            p -= 0.5;
        }
        p.clamp(-2.0, 1.5)
    }
}

/// What the bot learned about one zone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ZoneStats {
    /// The zone key (`World::zone_key_at`).
    pub zone: u16,
    /// Times the bot entered the zone.
    pub visits: u32,
    /// Quests the bot completed while in the zone.
    pub quests_done: u32,
    /// Times the bot died in the zone.
    pub deaths: u32,
    /// The bot's level on each visit, summed (for [`Self::avg_level`]).
    pub level_sum: u32,
}

impl ZoneStats {
    /// Average level the bot entered the zone at, 0 before any visit.
    pub fn avg_level(&self) -> f32 {
        if self.visits == 0 {
            0.0
        } else {
            self.level_sum as f32 / self.visits as f32
        }
    }
}

/// What the bot learned about one grind spawn cell (20 m, the grind goal's search cell).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RouteStats {
    /// The cell, `(x / 20, y / 20)` floored.
    pub cell: [i32; 2],
    /// Times the grind goal walked to this cell.
    pub visits: u32,
    /// Kills made from this cell.
    pub kills: u32,
    /// Times the bot arrived and found nothing.
    pub empties: u32,
}

impl RouteStats {
    /// A spawn that produced nothing too often: empty three times and never a kill.
    pub fn dead_spawn(&self) -> bool {
        self.empties >= 3 && self.kills == 0
    }
}

/// What the bot learned between runs. See the module docs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Learning {
    /// Per NPC template.
    pub monsters: Vec<MonsterStats>,
    /// Per zone key.
    pub zones: Vec<ZoneStats>,
    /// Per grind spawn cell.
    pub routes: Vec<RouteStats>,
}

/// Removes the entry with the least evidence (ties: the oldest, at the back) when `list`
/// is at `max` and `present` is false. Returns whether the caller may push.
fn make_room<T>(list: &mut Vec<T>, max: usize, present: bool, least: impl Fn(&T) -> u32) {
    if present || list.len() < max {
        return;
    }
    if let Some(i) = list
        .iter()
        .enumerate()
        .min_by_key(|(i, e)| (least(e), usize::MAX - *i))
        .map(|(i, _)| i)
    {
        list.remove(i);
    }
}

impl Learning {
    /// The record of `template`, if any.
    pub fn monster(&self, template: u32) -> Option<&MonsterStats> {
        self.monsters.iter().find(|m| m.template == template)
    }

    /// [`MonsterStats::preference`] for `template`, 0 when unknown.
    pub fn monster_preference(&self, template: u32) -> f32 {
        self.monster(template).map_or(0.0, |m| m.preference())
    }

    /// The record of zone `zone`, if any.
    pub fn zone(&self, zone: u16) -> Option<&ZoneStats> {
        self.zones.iter().find(|z| z.zone == zone)
    }

    /// The record of grind spawn `cell`, if any.
    pub fn route(&self, cell: [i32; 2]) -> Option<&RouteStats> {
        self.routes.iter().find(|r| r.cell == cell)
    }

    /// Whether grind spawn `cell` is a dead spawn (empty too often, no kill).
    pub fn route_dead(&self, cell: [i32; 2]) -> bool {
        self.route(cell).is_some_and(|r| r.dead_spawn())
    }

    /// Total monster evidence across templates: (kills, deaths, failures).
    pub fn monster_totals(&self) -> (u32, u32, u32) {
        self.monsters.iter().fold((0, 0, 0), |(k, d, f), m| {
            (
                k.saturating_add(m.kills),
                d.saturating_add(m.deaths),
                f.saturating_add(m.failures),
            )
        })
    }

    /// The record of `template`, creating it (evicting the least evidence when full) if absent.
    fn monster_mut(&mut self, template: u32) -> &mut MonsterStats {
        let i = self.monsters.iter().position(|m| m.template == template);
        if i.is_none() {
            make_room(&mut self.monsters, MAX_MONSTERS, false, |m| m.attempts());
            self.monsters.push(MonsterStats {
                template,
                ..MonsterStats::default()
            });
            let idx = self.monsters.len() - 1;
            return &mut self.monsters[idx];
        }
        &mut self.monsters[i.unwrap()]
    }

    /// The record of zone `zone`, creating it (evicting the least evidence when full) if absent.
    fn zone_mut(&mut self, zone: u16) -> &mut ZoneStats {
        let i = self.zones.iter().position(|z| z.zone == zone);
        if i.is_none() {
            make_room(&mut self.zones, MAX_ZONES, false, |z| z.visits);
            self.zones.push(ZoneStats {
                zone,
                ..ZoneStats::default()
            });
            let idx = self.zones.len() - 1;
            return &mut self.zones[idx];
        }
        &mut self.zones[i.unwrap()]
    }

    /// The record of grind spawn `cell`, creating it (evicting the least evidence when full) if absent.
    fn route_mut(&mut self, cell: [i32; 2]) -> &mut RouteStats {
        let i = self.routes.iter().position(|r| r.cell == cell);
        if i.is_none() {
            make_room(&mut self.routes, MAX_ROUTES, false, |r| r.visits);
            self.routes.push(RouteStats {
                cell,
                ..RouteStats::default()
            });
            let idx = self.routes.len() - 1;
            return &mut self.routes[idx];
        }
        &mut self.routes[i.unwrap()]
    }

    /// Records a kill of `template`: `hp_lost_pct` hit points lost from the fight's start,
    /// `duration_ms` from engage to the kill.
    pub fn record_kill(&mut self, template: u32, hp_lost_pct: u8, duration_ms: u64) {
        let m = self.monster_mut(template);
        m.kills = m.kills.saturating_add(1);
        m.hp_lost_sum = m
            .hp_lost_sum
            .saturating_add(u32::from(hp_lost_pct.clamp(0, 100)));
        m.time_ms_sum = m.time_ms_sum.saturating_add(duration_ms);
    }

    /// Records that the bot died fighting `template`.
    pub fn record_death(&mut self, template: u32) {
        let m = self.monster_mut(template);
        m.deaths = m.deaths.saturating_add(1);
    }

    /// Records a fight against `template` the bot gave up (lost, or out of reach).
    pub fn record_failure(&mut self, template: u32) {
        let m = self.monster_mut(template);
        m.failures = m.failures.saturating_add(1);
    }

    /// Records the bot entering zone `zone` at `level`.
    pub fn record_zone_visit(&mut self, zone: u16, level: u8) {
        let z = self.zone_mut(zone);
        z.visits = z.visits.saturating_add(1);
        z.level_sum = z.level_sum.saturating_add(u32::from(level));
    }

    /// Records a quest completed in zone `zone`.
    pub fn record_zone_quest_done(&mut self, zone: u16) {
        let z = self.zone_mut(zone);
        z.quests_done = z.quests_done.saturating_add(1);
    }

    /// Records the bot dying in zone `zone`.
    pub fn record_zone_death(&mut self, zone: u16) {
        let z = self.zone_mut(zone);
        z.deaths = z.deaths.saturating_add(1);
    }

    /// Records the grind goal walking to spawn cell `cell`.
    pub fn record_route_visit(&mut self, cell: [i32; 2]) {
        let r = self.route_mut(cell);
        r.visits = r.visits.saturating_add(1);
    }

    /// Records a kill made from spawn cell `cell`.
    pub fn record_route_kill(&mut self, cell: [i32; 2]) {
        let r = self.route_mut(cell);
        r.kills = r.kills.saturating_add(1);
    }

    /// Records the bot arriving at spawn cell `cell` and finding nothing.
    pub fn record_route_empty(&mut self, cell: [i32; 2]) {
        let r = self.route_mut(cell);
        r.empties = r.empties.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twenty_kills_and_no_deaths_raise_a_monster_and_three_deaths_lower_it() {
        let mut l = Learning::default();
        for _ in 0..20 {
            l.record_kill(55, 10, 5_000);
        }
        assert!(l.monster_preference(55) > 0.0, "proven kills help");
        let m = l.monster(55).unwrap();
        assert_eq!((m.kills, m.deaths), (20, 0));
        assert_eq!(m.avg_hp_lost(), 10.0);
        assert_eq!(m.avg_time_ms(), 5_000.0);

        let mut l = Learning::default();
        for _ in 0..3 {
            l.record_death(77);
        }
        assert!(l.monster_preference(77) < 0.0, "deaths hurt");
        assert_eq!(l.monster(77).unwrap().deaths, 3);
    }

    #[test]
    fn too_little_evidence_is_neutral_and_unknown_monsters_are_neutral() {
        let mut l = Learning::default();
        l.record_kill(1, 5, 1_000);
        l.record_kill(1, 5, 1_000);
        assert_eq!(l.monster_preference(1), 0.0, "two kills is luck");
        assert_eq!(l.monster_preference(99), 0.0);
        l.record_failure(1);
        // three attempts, two kills and a failure: mildly positive
        assert!(l.monster_preference(1) > 0.0);
        assert_eq!(l.monster_totals(), (2, 0, 1));
    }

    #[test]
    fn zones_accumulate_visits_quests_and_deaths_with_an_average_level() {
        let mut l = Learning::default();
        l.record_zone_visit(12, 10);
        l.record_zone_visit(12, 20);
        l.record_zone_quest_done(12);
        l.record_zone_death(12);
        let z = l.zone(12).unwrap();
        assert_eq!((z.visits, z.quests_done, z.deaths), (2, 1, 1));
        assert_eq!(z.avg_level(), 15.0);
        assert_eq!(l.zone(13), None);
    }

    #[test]
    fn a_spawn_found_empty_three_times_with_no_kill_is_dead() {
        let mut l = Learning::default();
        l.record_route_visit([3, 4]);
        l.record_route_empty([3, 4]);
        l.record_route_empty([3, 4]);
        assert!(!l.route_dead([3, 4]));
        l.record_route_empty([3, 4]);
        assert!(l.route_dead([3, 4]));
        l.record_route_kill([3, 4]);
        assert!(!l.route_dead([3, 4]), "a kill revives the spawn");
        assert_eq!(l.route([3, 4]).unwrap().visits, 1);
    }

    #[test]
    fn lists_are_bounded_and_evict_the_least_evidence() {
        let mut l = Learning::default();
        for t in 0..(MAX_MONSTERS as u32 + 5) {
            l.record_kill(t, 1, 1);
        }
        assert_eq!(l.monsters.len(), MAX_MONSTERS);
        assert!(l.monster(MAX_MONSTERS as u32 + 4).is_some());
        for z in 0..(MAX_ZONES as u16 + 5) {
            l.record_zone_visit(z, 1);
        }
        assert_eq!(l.zones.len(), MAX_ZONES);
        for i in 0..(MAX_ROUTES as i32 + 5) {
            l.record_route_visit([i, 0]);
        }
        assert_eq!(l.routes.len(), MAX_ROUTES);
        // an old journal without the learning keys loads
        let old: Learning = serde_json::from_str("{}").unwrap();
        assert!(old.monsters.is_empty());
    }

    #[test]
    fn learning_round_trips_through_json() {
        let mut l = Learning::default();
        l.record_kill(55, 30, 12_000);
        l.record_death(55);
        l.record_zone_visit(7, 11);
        l.record_route_empty([1, 2]);
        let back: Learning = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(back, l);
    }
}
