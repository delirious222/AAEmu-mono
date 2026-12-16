//! The game knowledge the central planner reasons over, read once from the baked world data.
//!
//! Everything here is static game truth (the compact database and the tables the world bakes):
//! which zones exist, what levels their quests are for, where their givers cluster, from which
//! level a bot can craft a trade pack. What a *particular bot* may do right now is the executor's
//! business (the goals judge their own eligibility); the planner only needs the shape of the game.

use std::collections::HashMap;

use crate::bot::goals::quest;

/// The quest shape of one zone, from the atlas.
#[derive(Debug, Clone)]
pub struct ZoneBrief {
    /// The client's zone key.
    pub zone: u16,
    /// The centre of the zone's quest givers (map plane).
    pub hub: [f32; 2],
    /// Distinct quests.
    pub quests: u16,
    /// The lowest and the highest quest level of the zone (0 when it has no quests).
    pub level_lo: u8,
    pub level_hi: u8,
}

/// The static game knowledge. Cheap to clone for shards; built once at startup.
#[derive(Debug, Clone, Default)]
pub struct Knowledge {
    /// The zones with quests, by zone key.
    pub zones: HashMap<u16, ZoneBrief>,
    /// The lowest level a bot can craft a trade pack at.
    pub min_pack_level: u8,
    /// The highest quest level the game has (beyond it only grinding levels).
    pub max_quest_level: u8,
}

impl Knowledge {
    /// Reads the world: the quest atlas (the same table the quest goal builds, so the two never
    /// disagree) and the trade pack craft level.
    pub fn build(world: &aa_world::World) -> Knowledge {
        let atlas = quest::atlas(world);
        let mut zones = HashMap::new();
        let mut max_quest_level = 0u8;
        for z in atlas.zones() {
            let mut brief = ZoneBrief {
                zone: z.zone,
                hub: z.hub,
                quests: z.quests,
                level_lo: u8::MAX,
                level_hi: 0,
            };
            for p in atlas.zone_points(z) {
                brief.level_lo = brief.level_lo.min(p.level);
                brief.level_hi = brief.level_hi.max(p.level);
                max_quest_level = max_quest_level.max(p.level);
            }
            if z.quests > 0 {
                zones.insert(z.zone, brief);
            }
        }
        Knowledge {
            min_pack_level: world.min_pack_craft_level(),
            max_quest_level,
            zones,
        }
    }

    /// The quest shape of `zone_key`, if the zone has quests.
    pub fn zone(&self, zone_key: u16) -> Option<&ZoneBrief> {
        self.zones.get(&zone_key)
    }

    /// Whether the zone the bot stands in still has anything at its level: it holds a quest
    /// within the slack the quest picker allows (at most one above the bot, none more than the
    /// trivial gap below — a bot that has out-levelled the place does not belong there). With
    /// only the zone's level range known, that is an interval overlap. A zone the atlas does not
    /// know fits a young bot (a starting area without quest data) and never an older one.
    pub fn zone_fits(&self, level: u8, zone_key: u16) -> bool {
        const ABOVE: u8 = 1;
        const TRIVIAL: u8 = crate::bot::goals::quest::progress::TRIVIAL_GAP;
        match self.zone(zone_key) {
            None => level <= 5,
            Some(z) => {
                z.level_lo <= level.saturating_add(ABOVE)
                    && z.level_hi.saturating_add(TRIVIAL) > level
            }
        }
    }

    /// Whether the game still has quests worth a bot of `level` (else it only grinds on): the
    /// picker allows a quest one level above the bot's.
    pub fn quests_exist_for(&self, level: u8) -> bool {
        self.max_quest_level.saturating_add(1) >= level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(key: u16, lo: u8, hi: u8) -> (u16, ZoneBrief) {
        (
            key,
            ZoneBrief {
                zone: key,
                hub: [0.0, 0.0],
                quests: 3,
                level_lo: lo,
                level_hi: hi,
            },
        )
    }

    fn k(zones: Vec<(u16, ZoneBrief)>, max_quest_level: u8) -> Knowledge {
        Knowledge {
            zones: zones.into_iter().collect(),
            min_pack_level: 10,
            max_quest_level,
        }
    }

    #[test]
    fn a_zone_fits_only_its_level_band() {
        let k = k(vec![zone(7, 1, 10)], 50);
        // in the band, and as long as its top quests are not trivial yet
        assert!(k.zone_fits(1, 7));
        assert!(k.zone_fits(10, 7));
        assert!(k.zone_fits(11, 7));
        assert!(k.zone_fits(15, 7));
        // too weak or out-levelled: the bot does not belong there
        assert!(!k.zone_fits(16, 7));
        assert!(!k.zone_fits(20, 7));
    }

    #[test]
    fn an_unknown_zone_fits_a_young_bot_only() {
        let k = k(vec![], 50);
        assert!(k.zone_fits(1, 999));
        assert!(!k.zone_fits(6, 999));
    }

    #[test]
    fn quests_must_reach_the_bot_level() {
        let k = k(vec![zone(7, 1, 10)], 10);
        assert!(k.quests_exist_for(9));
        assert!(!k.quests_exist_for(12));
    }
}
