//! The game knowledge the central planner reasons over, read once from the baked world data.
//!
//! Everything here is static game truth (the compact database and the tables the world bakes):
//! which zones exist, what levels their quests are for, where their givers cluster, from which
//! level a bot can craft a trade pack. What a *particular bot* may do right now is the executor's
//! business (the goals judge their own eligibility); the planner only needs the shape of the game.

use std::collections::HashMap;

use crate::bot::gear::eval::Tier;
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

/// One recipe the planner may queue, flattened from the world's craft data. Trade packs are
/// not here: they are the trade run's business, not a bench job.
#[derive(Debug, Clone)]
pub struct CraftBrief {
    /// `crafts.id`.
    pub id: u32,
    /// The product item (the first `craft_products` row).
    pub product: u32,
    /// The character level the craft skill requires (0 = none).
    pub req_level: u8,
    /// The bench doodad templates that offer the recipe. Empty when only the required doodad
    /// itself takes the cast — a placed workbench, usually inside somebody's yard.
    pub benches: Box<[u32]>,
    /// The doodad template the recipe requires (0 = none).
    pub req_doodad: u32,
    /// The materials the bot can craft itself: their own recipes exist, so the planner may
    /// have to plan them (buy, gather or craft) before the cast.
    pub chain: Box<[u32]>,
}

impl CraftBrief {
    /// Whether the cast happens on a placed workbench rather than a public bench of the world:
    /// the recipe names no bench and requires a doodad. A bot without a house has no such place
    /// of its own — the planner plans the house before the craft.
    pub fn needs_place(&self) -> bool {
        self.benches.is_empty() && self.req_doodad != 0
    }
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
    /// The bench recipes, by product item.
    pub crafts: HashMap<u32, CraftBrief>,
    /// The recipes a bot may climb, `(req_level, product)` ascending.
    pub craft_ladder: Box<[(u8, u32)]>,
    /// Per gear band, the highest item level a merchant sells that the band can wear
    /// (0 = nothing in reach in the shop data).
    pub vendor_item_level: [u8; BANDS],
    /// Per gear band, whether some recipe produces a piece the band can wear.
    pub crafted_bands: [bool; BANDS],
}

/// The gear bands (`Tier::of_level`, bands of ten levels).
pub const BANDS: usize = 6;

impl Knowledge {
    /// Reads the world: the quest atlas (the same table the quest goal builds, so the two never
    /// disagree), the trade pack craft level, the bench recipes and the gear sources.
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
        // The bench recipes. Trade packs stay out; a second pass resolves the craftable
        // materials once every recipe is in the map.
        let mut crafts = HashMap::new();
        for c in world.crafts().iter().filter(|c| !c.is_pack) {
            crafts.insert(
                c.product.0,
                CraftBrief {
                    id: c.id,
                    product: c.product.0,
                    req_level: c.req_level,
                    benches: c.benches.clone(),
                    req_doodad: c.req_doodad,
                    chain: Box::default(),
                },
            );
        }
        let mut chains: Vec<(u32, Vec<u32>)> = Vec::new();
        for c in world.crafts().iter().filter(|c| !c.is_pack) {
            let chain: Vec<u32> = c
                .materials
                .iter()
                .filter(|(item, _)| crafts.contains_key(item))
                .map(|(item, _)| *item)
                .collect();
            chains.push((c.product.0, chain));
        }
        for (product, chain) in chains {
            if let Some(c) = crafts.get_mut(&product) {
                c.chain = chain.into_boxed_slice();
            }
        }
        let mut ladder: Vec<(u8, u32)> =
            crafts.values().map(|c| (c.req_level, c.product)).collect();
        ladder.sort_unstable();
        // The gear sources: what merchants sell and what the benches make, per band.
        let gear = world.gear();
        let mut vendor_item_level = [0u8; BANDS];
        let mut crafted_bands = [false; BANDS];
        for s in gear.sold() {
            let Some(g) = gear.item(s.item) else { continue };
            for (band, top) in vendor_item_level.iter_mut().enumerate() {
                if g.req <= band_top(band) {
                    *top = (*top).max(g.level);
                }
            }
        }
        for c in crafts.values() {
            let Some(g) = gear.item(c.product) else {
                continue;
            };
            for (band, made) in crafted_bands.iter_mut().enumerate() {
                if Tier::of_level(u8::try_from(band * 10 + 9).unwrap_or(255)).min_item_level
                    <= g.level
                    && g.req <= band_top(band)
                {
                    *made = true;
                }
            }
        }
        Knowledge {
            zones,
            min_pack_level: world.min_pack_craft_level(),
            max_quest_level,
            crafts,
            craft_ladder: ladder.into_boxed_slice(),
            vendor_item_level,
            crafted_bands,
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

    /// The recipe that produces `product`, if the data knows one.
    pub fn craft(&self, product: u32) -> Option<&CraftBrief> {
        self.crafts.get(&product)
    }

    /// The most demanding recipe a bot of `level` may work (the top of the ladder it has
    /// reached): the craft goal is a long-haul job, so the planner aims high.
    pub fn craft_pick(&self, level: u8) -> Option<&CraftBrief> {
        let product = self
            .craft_ladder
            .iter()
            .rev()
            .find(|(req, _)| *req <= level)
            .map(|(_, product)| *product)?;
        self.craft(product)
    }

    /// Where a bot of `level` gets the pieces of its tier, for the plan's reason line.
    pub fn gear_note(&self, level: u8) -> &'static str {
        let band = Tier::of_level(level).band as usize;
        if self
            .vendor_item_level
            .get(band)
            .is_some_and(|&l| l >= Tier::of_level(level).min_item_level)
        {
            "merchants sell the pieces of my tier"
        } else if self.crafted_bands.get(band).copied().unwrap_or(false) {
            "the craft benches make the pieces of my tier"
        } else {
            "the auction, the quests and the drops carry my tier"
        }
    }
}

/// The highest character level band `band` (0..=5) dresses: bands of ten levels, the top band
/// unbounded.
fn band_top(band: usize) -> u8 {
    if band >= BANDS - 1 {
        u8::MAX
    } else {
        u8::try_from(band * 10 + 9).unwrap_or(u8::MAX)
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
            ..Knowledge::default()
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

    fn recipe(product: u32, req_level: u8) -> CraftBrief {
        CraftBrief {
            id: product,
            product,
            req_level,
            benches: Box::from([77u32]),
            req_doodad: 0,
            chain: Box::default(),
        }
    }

    #[test]
    fn the_ladder_gives_the_top_recipe_the_bot_has_reached() {
        let mut k = k(vec![], 50);
        for (product, req) in [(101u32, 0u8), (102, 10), (103, 20), (104, 30)] {
            k.crafts.insert(product, recipe(product, req));
        }
        let mut ladder: Vec<(u8, u32)> = k
            .crafts
            .values()
            .map(|c| (c.req_level, c.product))
            .collect();
        ladder.sort_unstable();
        k.craft_ladder = ladder.into_boxed_slice();
        assert_eq!(k.craft_pick(5).map(|c| c.product), Some(101));
        assert_eq!(k.craft_pick(24).map(|c| c.product), Some(103));
        assert_eq!(k.craft_pick(99).map(|c| c.product), Some(104));
        // an empty ladder has nothing to pick
        assert!(Knowledge::default().craft_pick(30).is_none());
    }

    #[test]
    fn a_recipe_without_a_bench_needs_a_place_of_ones_own() {
        let mut c = recipe(101, 10);
        assert!(!c.needs_place(), "a public bench is not a place problem");
        c.benches = Box::default();
        c.req_doodad = 4_421;
        assert!(c.needs_place());
        c.req_doodad = 0;
        assert!(!c.needs_place(), "no requirement at all: any bench works");
    }

    #[test]
    fn the_gear_note_tells_where_the_tier_comes_from() {
        let mut k = k(vec![], 50);
        // band 1 (levels 10-19): a merchant sells item level 12, so the shop carries the tier
        k.vendor_item_level[1] = 12;
        assert_eq!(k.gear_note(15), "merchants sell the pieces of my tier");
        // band 2: nothing sold, but a bench makes a piece
        k.crafted_bands[2] = true;
        assert_eq!(
            k.gear_note(25),
            "the craft benches make the pieces of my tier"
        );
        // band 4: nothing known at all
        assert_eq!(
            k.gear_note(45),
            "the auction, the quests and the drops carry my tier"
        );
    }
}
