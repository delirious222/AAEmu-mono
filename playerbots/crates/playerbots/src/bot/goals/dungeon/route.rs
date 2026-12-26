//! The route through an instance dungeon: where the hostile NPCs of the world's spawn list stand,
//! grouped into stops and ordered nearest-next with the bosses last.
//!
//! The static spawn list ([`aa_world::travel::InstanceWorld::npcs`]) is what the bot knows
//! before it enters; once inside, the units the server shows are the truth. The route only says
//! where to go next, so the party walks through the dungeon instead of waiting for monsters to
//! come. Pure functions, no world lookups: the caller says which templates are hostile.

use aa_world::travel::InstanceNpc;

/// Spawns closer than this (metres, horizontally) on about the same floor make one stop.
pub const CLUSTER_M: f32 = 18.0;
/// Spawns further apart than this in height are on different floors.
pub const FLOOR_M: f32 = 8.0;
/// Most stops of a route.
pub const MAX_STOPS: usize = 48;

/// A place on the route.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    /// Centre (x).
    pub x: f32,
    /// Centre (y).
    pub y: f32,
    /// Mean height of the spawns.
    pub z: f32,
    /// Hostile spawns in the stop.
    pub mobs: u8,
    /// Template of a boss that spawns here (0 = none).
    pub boss: u32,
}

impl Stop {
    /// Whether a boss spawns here.
    pub fn is_boss(&self) -> bool {
        self.boss != 0
    }

    /// Horizontal distance from `p` to the stop.
    pub fn dist2d(&self, p: [f32; 3]) -> f32 {
        ((self.x - p[0]).powi(2) + (self.y - p[1]).powi(2)).sqrt()
    }
}

/// The bosses of the instance worlds the bots know, by template. (The spawn data has no boss
/// flag, and an NPC's grade says nothing about it — dungeon bosses are often grade 2 or 7, the
/// grades of ordinary mobs — so the lists are curated from the server data.)
///
/// A template is on a list when it is a grade 3-5 (BossA/B/C) unique spawn with a proper name,
/// when the `indun_event_npc_spawneds` / `indun_event_npc_killeds` tables name it (the scripted
/// dungeons spawn or kill their bosses through events; in the 1.2 data every such boss is also
/// a static spawn), or when it is another phase template of such a boss (the same name at
/// another grade or level). Spawn helpers are never bosses and stay off the lists even at boss
/// grades: names with 스폰노예/스폰NPC (spawn slave), 연출용/투명NPC (staging / invisible NPC),
/// 전리품 상자/보물상자 (loot box), 소환 npc (summon npc) or 컷씬 (cutscene). The worlds that
/// are not dungeons (the prologue, the training camps) and the empty world (nachashgar_easy)
/// have no list; the ambiguous grade 2 uniques (the Howling Abyss' Marius, Lukaro, Clovia and
/// Tainim, the library's Gildaron, Shemika and Bennuta) are left off until a live run confirms
/// them.
pub fn bosses_of(world: &str) -> &'static [u32] {
    match world {
        // Cutting Wind Mines (18-55): Right Hand of Nerta Vera, Nerta (twice: the fight — 11362
        // and the phase template 12146), Stonebrother Colossus, Okape the Slayer
        "instance_cuttingwind_deadmine" => &[11362, 11363, 12146, 12150, 12188],
        // Sal Temple, the palace underground (18-55): Training Instructor Tusan (9796, 10081),
        // Melkina Who Dreams of Purification (9809, 10073), the Sapira Flame Sorcerer (10075),
        // Monk (10087) and Assassin (10724), Sapira's Secret Weapon (10816), and the final
        // boss, Sapira's Arkmit Incarnate (12189)
        "instance_sal_temple" => &[9796, 9809, 10073, 10075, 10081, 10087, 10724, 10816, 12189],
        // Howling Abyss (40-55): Musperosa, Eye of the Elder God (11195), Sir Travis Godfrey,
        // the Iron-Blade Knight Commander (11200, 12104), Kaleil of the Cursed Blessing
        // (11201, 12137, 12145), Vaiboros, Master of Vanity (11265)
        "instance_howling_abyss" => &[11195, 11200, 11201, 11265, 12104, 12137, 12145],
        // (Ancient) Howling Abyss (50-55): the same bosses at their level-50 templates
        "instance_howling_abyss_2" => &[12758, 12759, 12761, 12762, 12788, 12793, 12796],
        // Burnt Castle Armory (31-55): Storekeeper Shoble (8960), Prince Hieronymus (8962),
        // Flame Watcher Winds (12190) — the staging spawns name them the first to third boss
        "instance_burntcastle_armory" => &[8960, 8962, 12190],
        // Cradle of Destruction (45-55): Karim Who Embroiders Nightmares (11167), Mad Sprigan
        // (11169), Siranus the Soul Flayer (11170), Metamoze the Destruction Star (11171)
        "instance_cradle_of_destruction" => &[11167, 11169, 11170, 11171],
        // Hadir's Farm (31-55): Belar of the Blue Blood (9792 and the phase templates 10065,
        // 10070, 10165), the Rotten Chunk (9793), Marmas Who Drinks the Death Throes (9798),
        // Ambros the Dahuta Priest (13741, 13799)
        "instance_hadir_farm" => &[9792, 9793, 9798, 10065, 10070, 10165, 13741, 13799],
        // The Eternal Isle (50-55): Aranzibia, which an event spawns and an event kills
        "instance_immortal_isle" => &[13712],
        "instance_immortal_isle_easy" => &[13712],
        // Nachashgar (50-55): the event bosses Twisted Dushini (12605), Creeping Barki (12962),
        // Chanting Lerman (12971), Broken-Wing Anerin (12974), Red-Smile Carmilla (12976), and
        // the two Nachashgar Guardians (14670, 14671)
        "instance_nachashgar" => &[12605, 12962, 12971, 12974, 12976, 14670, 14671],
        // The library (50-55, the reading rooms): Tasitus (13966, 14642), Pintum (13967,
        // 14638), Ringmeiren the Frozen Writer (13968, 14613), Steno (14169, 14620), Actum the
        // Study Guardian (14232, 14614), Tirenep the Head Librarian (14316), the Dahu Treasure
        // Thief (13969, 14352, 14716), the Guardian of Eanad (14334, 14682), Rawan Alexander
        // (14330), Cloin Halnak (14360), the Examiner Win (14364), the Secret Garden Keeper
        // (14897) and Cloin's Study Watchman (14898)
        "instance_library" => &[
            13966, 13967, 13968, 13969, 14169, 14232, 14316, 14330, 14334, 14352, 14360, 14364,
            14613, 14614, 14620, 14638, 14642, 14682, 14716, 14897, 14898,
        ],
        _ => &[],
    }
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Plans the route: the hostile spawns (`hostile(template)`) grouped into stops, those without a
/// boss in order of nearest-next from `start`, then the boss stops the same way.
pub fn plan(
    npcs: &[InstanceNpc],
    start: [f32; 3],
    bosses: &[u32],
    hostile: impl Fn(u32) -> bool,
) -> Vec<Stop> {
    let spawns: Vec<&InstanceNpc> = npcs.iter().filter(|n| hostile(n.template)).collect();
    // single-linkage clusters (union-find over the spawns)
    let mut parent: Vec<usize> = (0..spawns.len()).collect();
    for i in 0..spawns.len() {
        for j in i + 1..spawns.len() {
            let (a, b) = (spawns[i].pos, spawns[j].pos);
            let flat = ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();
            if flat <= CLUSTER_M && (a.z - b.z).abs() <= FLOOR_M {
                let (ra, rb) = (root(&mut parent, i), root(&mut parent, j));
                if ra != rb {
                    parent[rb] = ra;
                }
            }
        }
    }
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for i in 0..spawns.len() {
        let r = root(&mut parent, i);
        match groups.iter_mut().find(|g| g.0 == r) {
            Some(g) => g.1.push(i),
            None => groups.push((r, vec![i])),
        }
    }
    let stops: Vec<Stop> = groups
        .iter()
        .map(|(_, members)| {
            let n = members.len() as f32;
            let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
            let mut boss = 0;
            for &m in members {
                let p = spawns[m].pos;
                x += p.x;
                y += p.y;
                z += p.z;
                if boss == 0 && bosses.contains(&spawns[m].template) {
                    boss = spawns[m].template;
                }
            }
            Stop {
                x: x / n,
                y: y / n,
                z: z / n,
                mobs: members.len().min(255) as u8,
                boss,
            }
        })
        .collect();
    let (mut plain, mut last): (Vec<Stop>, Vec<Stop>) =
        stops.into_iter().partition(|s| !s.is_boss());
    let mut at = start;
    let mut route = Vec::with_capacity(plain.len() + last.len());
    for list in [&mut plain, &mut last] {
        while let Some((i, _)) = list
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.dist2d(at)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
        {
            let s = list.remove(i);
            at = [s.x, s.y, s.z];
            route.push(s);
        }
    }
    if route.len() > MAX_STOPS {
        // keep the bosses: drop plain stops from the middle of the plain part
        let plain_n = route.iter().filter(|s| !s.is_boss()).count();
        let cut = (route.len() - MAX_STOPS).min(plain_n);
        let from = (plain_n - cut) / 2;
        route.drain(from..from + cut);
    }
    route
}

#[cfg(test)]
mod tests {
    use super::*;
    use aa_world::Vec3;

    fn npc(template: u32, x: f32, y: f32, z: f32) -> InstanceNpc {
        InstanceNpc {
            template,
            pos: Vec3::new(x, y, z),
            level: 20,
            grade: 6,
            aggressive: true,
        }
    }

    fn all(_: u32) -> bool {
        true
    }

    #[test]
    fn spawns_close_together_make_one_stop() {
        let npcs = [
            npc(1, 100.0, 100.0, 10.0),
            npc(1, 110.0, 100.0, 10.0),
            npc(1, 120.0, 105.0, 10.0),
            npc(1, 400.0, 100.0, 10.0),
        ];
        let r = plan(&npcs, [0.0, 0.0, 10.0], &[], all);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].mobs, 3);
        assert!((r[0].x - 110.0).abs() < 0.1 && (r[0].y - 101.67).abs() < 0.1);
        assert_eq!(r[1].mobs, 1);
    }

    #[test]
    fn floors_are_separate_stops() {
        let npcs = [npc(1, 100.0, 100.0, 10.0), npc(1, 102.0, 100.0, 40.0)];
        assert_eq!(plan(&npcs, [0.0; 3], &[], all).len(), 2);
    }

    #[test]
    fn the_route_goes_nearest_next() {
        let npcs = [
            npc(1, 300.0, 0.0, 0.0),
            npc(1, 100.0, 0.0, 0.0),
            npc(1, 200.0, 0.0, 0.0),
        ];
        let r = plan(&npcs, [0.0; 3], &[], all);
        let xs: Vec<f32> = r.iter().map(|s| s.x).collect();
        assert_eq!(xs, [100.0, 200.0, 300.0]);
        // from the far end it is the other way round
        let r = plan(&npcs, [400.0, 0.0, 0.0], &[], all);
        let xs: Vec<f32> = r.iter().map(|s| s.x).collect();
        assert_eq!(xs, [300.0, 200.0, 100.0]);
    }

    #[test]
    fn bosses_come_last() {
        let npcs = [
            npc(7, 100.0, 0.0, 0.0), // a boss, nearest to the start
            npc(1, 200.0, 0.0, 0.0),
            npc(1, 300.0, 0.0, 0.0),
            npc(8, 500.0, 0.0, 0.0), // another boss
        ];
        let r = plan(&npcs, [0.0; 3], &[7, 8], all);
        let xs: Vec<f32> = r.iter().map(|s| s.x).collect();
        assert_eq!(xs, [200.0, 300.0, 100.0, 500.0]);
        assert_eq!(r[2].boss, 7);
        assert!(r[2].is_boss() && !r[0].is_boss());
    }

    #[test]
    fn friendly_npcs_are_left_out() {
        let npcs = [npc(502, 10.0, 0.0, 0.0), npc(11106, 200.0, 0.0, 0.0)];
        let r = plan(&npcs, [0.0; 3], &[], |t| t != 502);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].x, 200.0);
        assert!(plan(&[], [0.0; 3], &[], all).is_empty());
    }

    #[test]
    fn long_routes_are_cut_but_keep_the_bosses() {
        let npcs: Vec<InstanceNpc> = (0..100)
            .map(|i| npc(if i == 99 { 9 } else { 1 }, i as f32 * 50.0, 0.0, 0.0))
            .collect();
        let r = plan(&npcs, [0.0; 3], &[9], all);
        assert_eq!(r.len(), MAX_STOPS);
        assert!(r.last().unwrap().is_boss());
    }

    #[test]
    fn the_curated_boss_lists_cover_the_dungeons() {
        // Cutting Wind gained the second Nerta template (12146, the phase twin of 11362)
        let cw = bosses_of("instance_cuttingwind_deadmine");
        assert!(cw.contains(&12188) && cw.contains(&11362) && cw.contains(&12146));
        // Sal Temple, the other 18-55 dungeon, is curated (the final boss, the secret weapon)
        let sal = bosses_of("instance_sal_temple");
        assert!(sal.contains(&12189) && sal.contains(&10816));
        // the scripted dungeons: event bosses and guardians
        assert!(bosses_of("instance_nachashgar").contains(&12605));
        assert!(bosses_of("instance_library").len() >= 20);
        // every real dungeon world is curated
        for w in [
            "instance_cuttingwind_deadmine",
            "instance_sal_temple",
            "instance_howling_abyss",
            "instance_howling_abyss_2",
            "instance_burntcastle_armory",
            "instance_cradle_of_destruction",
            "instance_hadir_farm",
            "instance_immortal_isle",
            "instance_immortal_isle_easy",
            "instance_nachashgar",
            "instance_library",
        ] {
            assert!(!bosses_of(w).is_empty(), "{w} should be curated");
        }
        // worlds that are not dungeons, or empty, stay empty
        assert!(bosses_of("instance_prologue").is_empty());
        assert!(bosses_of("instance_training_camp").is_empty());
        assert!(bosses_of("instance_training_camp_1on1").is_empty());
        assert!(bosses_of("instance_nachashgar_easy").is_empty());
        assert!(bosses_of("instance_unknown_world").is_empty());
    }

    #[test]
    fn the_boss_lists_have_no_duplicates_and_no_spawn_helpers() {
        for w in [
            "instance_cuttingwind_deadmine",
            "instance_sal_temple",
            "instance_howling_abyss",
            "instance_howling_abyss_2",
            "instance_burntcastle_armory",
            "instance_cradle_of_destruction",
            "instance_hadir_farm",
            "instance_immortal_isle",
            "instance_immortal_isle_easy",
            "instance_nachashgar",
            "instance_library",
        ] {
            let list = bosses_of(w);
            let mut sorted = list.to_vec();
            sorted.sort_unstable();
            let n = sorted.len();
            sorted.dedup();
            assert_eq!(sorted.len(), n, "{w} should list each boss once");
        }
        // the spawn helpers that share the boss grades stay off (the templates a probe of the
        // 1.2 data flagged: loot boxes, spawn slaves, staging NPCs, summon NPCs, researcher mobs)
        let helpers: [(&str, &[u32]); 6] = [
            ("instance_howling_abyss", &[14331]),
            ("instance_howling_abyss_2", &[14329]),
            ("instance_nachashgar", &[13433, 13441, 13341, 14408, 14672]),
            ("instance_library", &[14615, 14619, 14651, 14660]),
            ("instance_cuttingwind_deadmine", &[12113, 12153]),
            ("instance_burntcastle_armory", &[10474, 10571, 10815]),
        ];
        for (w, ids) in helpers {
            for &id in ids {
                assert!(!bosses_of(w).contains(&id), "{w} should not list {id}");
            }
        }
    }
}
