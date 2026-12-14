//! Crafting: a bot works a recipe at a bench like a player does.
//!
//! The goal takes the item the operator configured (`[crafting] item`), finds the recipe that
//! produces it in the game data (`World::craft_for_product`) and sees the job through: the
//! missing materials are bought from a merchant that sells them (`CSBuyItems`, copper, from the
//! shop data) or gathered from the world's gather doodads, the bot walks to a bench that offers
//! the recipe and casts it (`CSExecuteCraft`), and the bag is watched until it holds the target
//! count. Every way out is legitimate game mechanics — no GM command is ever sent (the policy
//! is enforced in [`Ctx::gm`](crate::bot::ctx::Ctx::gm), which refuses everything).
//!
//! The craft flow is the server's real one (`systems/economy/craft.rs`): the craft is a skill
//! cast on the bench doodad, the server validates the materials, the bench access and the
//! labor, and hands out the product when the cast's `CraftEffect` applies. The bot only waits
//! and counts. The work is a batch: the server repeats a craft until the materials run out, so
//! the machine returns to the supply phase after every product and stops when the bag is full.
//!
//! The decision logic lives in the pure [`Machine`] (`Input` in, [`Act`]s out, tested against
//! synthetic surroundings); the goal's tick only gathers what the machine's current [`Need`]
//! asks for out of the state and the world. Switched off unless `[crafting] enabled` and
//! `item` are set; the target count, the material sources and the trip limit are the other
//! `[crafting]` keys ([`crate::config::CraftingCfg`]).

use aa_proto::cs;
use aa_world::economy::Craft;
use aa_world::geom::Vec3;
use pb_web::Activity;
use smallvec::SmallVec;

use crate::bot::ctx::Ctx;
use crate::bot::motion::Pace;
use crate::bot::state::{dist2d, UnitKind};

use super::{FailReason, GoalStatus};

/// The bot is within this distance of a merchant, a gather spot or a bench before it acts.
const REACH_M: f32 = 3.2;
/// The walk stops this far short of a target's spawn (the doodad or NPC streams in by then).
const WALK_RADIUS_M: f32 = 2.0;
/// A buy, a gather cast or a craft cast is answered within this (plus the cast time).
const WAIT_MS: u64 = 12_000;
/// At most this many tries per material before the goal gives up on the way.
const MAX_TRIES: u8 = 3;
/// At most this many craft casts before the goal gives up.
const MAX_CASTS: u8 = 4;
/// The whole job takes at most this long (bot clock).
const TOTAL_MS: u64 = 45 * 60_000;

/// What the machine is waiting for, so the goal knows what to look up this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Nothing in particular (the bag is full, or a wait is running).
    Nothing,
    /// The sellers and gather spots of `item` (the first short material).
    Material { item: u32 },
    /// The benches of the recipe.
    Bench,
}

/// One material's ways of getting it, resolved by the goal each tick (all optional: the world
/// may offer nothing of the kind).
#[derive(Debug, Default, Clone, Copy)]
pub struct Source {
    /// The material item.
    pub item: u32,
    /// A living merchant in view that sells it: `(object, position, template, price per one)`.
    pub merchant: Option<(u32, [f32; 3], u32, u32)>,
    /// Where a merchant of it stands (the nearest spawn), for the walk when none is in view.
    pub merchant_spawn: Option<[f32; 2]>,
    /// A gather doodad in view that yields it: `(object, position, template, use skill)`.
    pub gather: Option<(u32, [f32; 3], u32, u32)>,
    /// Where one grows (the nearest spawn), for the walk when none is in view.
    pub gather_spawn: Option<[f32; 2]>,
}

/// What the bot knows this tick.
pub struct Input<'a> {
    /// Bot clock, ms.
    pub now_ms: u64,
    /// The bot's position.
    pub pos: [f32; 3],
    /// How many of the product the bag holds.
    pub product_held: i64,
    /// The bot's money, copper.
    pub money: i64,
    /// What the bag holds: `item -> count` (the state's counts).
    pub held: &'a dyn Fn(u32) -> i64,
    /// The ways of getting each material (parallel to the recipe's material list, same order).
    pub sources: &'a [Source],
    /// A bench in view that offers the recipe: `(object, position)`.
    pub bench: Option<(u32, [f32; 3])>,
    /// Where a bench stands (the nearest spawn), for the walk when none is in view.
    pub bench_spawn: Option<[f32; 2]>,
    /// The server refused a packet since the last send (`(error, object)`).
    pub refused: Option<(i16, u32)>,
}

/// What the machine tells the bot to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Say(String),
    /// Walk to a point (a spawn of the seller, the gather spot or the bench).
    Travel {
        x: f32,
        y: f32,
    },
    StopMotion,
    Face {
        x: f32,
        y: f32,
    },
    /// Buy `count` of the material from the merchant `npc`.
    Buy {
        npc: u32,
        item: u32,
        count: u32,
    },
    /// Cast the gather skill on the doodad.
    Gather {
        skill: u32,
        doodad: u32,
    },
    /// Cast the recipe at the bench.
    Craft {
        craft: u32,
        bench: u32,
    },
}

/// The job the goal works on: a resolved recipe and the rules of the work.
#[derive(Debug, Clone)]
struct Job {
    /// The recipe (a clone from the world data).
    craft: Craft,
    /// The bag should hold this many of the product when the job is done.
    target: u32,
    /// Buy missing materials from a merchant.
    buy: bool,
    /// Gather missing materials from gather doodads.
    gather: bool,
    /// The most a purchase may cost, in percent of the bot's money.
    max_spend_pct: u8,
}

/// The crafting state machine. See the module docs.
#[derive(Debug)]
pub struct Machine {
    job: Job,
    phase: Phase,
    /// What the goal should look up next.
    need: Need,
    /// When the current wait started (a buy, a gather cast, a craft cast or a bench stream).
    sent_ms: u64,
    /// How many tries the current step has had.
    tries: u8,
    /// How many craft casts went out.
    casts: u8,
    /// Product count when the last cast went out (the cast is answered when the bag grows).
    cast_from: i64,
    /// When the job started.
    since_ms: u64,
    /// The last line said (not repeated).
    said: Option<String>,
    /// Set by [`Machine::fail`]; the step that sees it returns `Failed`.
    failed: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    /// Get the materials.
    Supply,
    /// Walk to a bench and cast.
    Bench,
    /// Wait for the product.
    Crafting,
}

impl Machine {
    fn new(job: Job, now_ms: u64) -> Machine {
        Machine {
            job,
            phase: Phase::Supply,
            need: Need::Nothing,
            sent_ms: 0,
            tries: 0,
            casts: 0,
            cast_from: 0,
            since_ms: now_ms,
            said: None,
            failed: false,
        }
    }

    /// What the goal should look up for the next tick.
    pub fn need(&self) -> Need {
        self.need
    }

    /// When the current wait started (for the refusal window).
    pub fn wait_started_ms(&self) -> u64 {
        self.sent_ms
    }

    /// The job's recipe (the goal reads the material list and the benches of it).
    fn job(&self) -> &Job {
        &self.job
    }

    /// One tick: `io` in, acts out, and the goal status.
    pub fn step(&mut self, io: &Input<'_>) -> (Vec<Act>, GoalStatus) {
        let mut acts = Vec::new();
        if io.product_held >= i64::from(self.job.target) {
            self.say(
                &mut acts,
                format!(
                    "crafting: the bag holds {} of {}",
                    io.product_held, self.job.craft.name
                ),
            );
            self.need = Need::Nothing;
            return (acts, GoalStatus::Done);
        }
        if io.now_ms.saturating_sub(self.since_ms) > TOTAL_MS {
            self.need = Need::Nothing;
            return (acts, GoalStatus::Failed(FailReason::Timeout));
        }
        // a phase may hand over to the next one without anything to do (all materials there ->
        // bench); run the hand-over in the same tick, at most twice (supply -> bench -> craft)
        for _ in 0..2 {
            let before = self.phase.clone();
            match self.phase {
                Phase::Supply => self.supply(io, &mut acts),
                Phase::Bench => self.bench(io, &mut acts),
                Phase::Crafting => self.crafting(io, &mut acts),
            }
            if self.failed || !acts.is_empty() || self.phase == before {
                break;
            }
        }
        let status = if self.failed {
            GoalStatus::Failed(FailReason::Other(""))
        } else {
            GoalStatus::Running
        };
        (acts, status)
    }

    /// The first material the bag does not cover: `(item, missing count)`.
    fn missing(&self, io: &Input<'_>) -> Option<(u32, u32)> {
        self.job
            .craft
            .materials
            .iter()
            .copied()
            .find_map(|(item, n)| {
                let have = (io.held)(item).max(0) as u32;
                (have < n).then_some((item, n - have))
            })
    }

    fn supply(&mut self, io: &Input<'_>, acts: &mut Vec<Act>) {
        let Some((item, count)) = self.missing(io) else {
            self.phase = Phase::Bench;
            self.tries = 0;
            self.sent_ms = 0;
            self.need = Need::Bench;
            return;
        };
        self.need = Need::Material { item };
        let ways: Vec<&Source> = io.sources.iter().filter(|s| s.item == item).collect();
        if ways.is_empty() {
            // (the goal builds the sources in the recipe's order; this cannot miss)
            self.fail(acts, format!("crafting: no source for material {item}"));
            return;
        }
        // buy first: a merchant in town is usually closer than the spot where it grows
        if self.job.buy {
            // the merchant info may sit on any source of this material
            let src = ways.iter().find_map(|s| s.merchant.map(|m| (s, m)));
            if let Some((_, (npc, pos, _template, price))) = src {
                self.at_merchant(io, acts, item, count, (npc, pos, price));
                return;
            }
            if let Some(spawn) = ways.iter().find_map(|s| s.merchant_spawn) {
                acts.push(Act::Travel {
                    x: spawn[0],
                    y: spawn[1],
                });
                return;
            }
        }
        if self.job.gather {
            let src = ways.iter().find_map(|s| s.gather.map(|g| (s, g)));
            if let Some((_, (doodad, pos, _template, skill))) = src {
                self.at_gather(io, acts, item, doodad, pos, skill);
                return;
            }
            if let Some(spawn) = ways.iter().find_map(|s| s.gather_spawn) {
                acts.push(Act::Travel {
                    x: spawn[0],
                    y: spawn[1],
                });
                return;
            }
        }
        self.fail(
            acts,
            format!(
                "crafting: no way to get {} x {} (no merchant, no gather spot in the data), cannot craft {}",
                count, item, self.job.craft.name
            ),
        );
    }

    /// In reach of a merchant that sells the material.
    fn at_merchant(
        &mut self,
        io: &Input<'_>,
        acts: &mut Vec<Act>,
        item: u32,
        count: u32,
        way: (u32, [f32; 3], u32),
    ) {
        let (npc, pos, price) = way;
        if dist2d(io.pos, pos) > REACH_M {
            acts.push(Act::Travel {
                x: pos[0],
                y: pos[1],
            });
            return;
        }
        // the price guard: the whole purchase stays within the share of the money
        let budget = io
            .money
            .max(0)
            .saturating_mul(i64::from(self.job.max_spend_pct))
            / 100;
        if i64::from(price) * i64::from(count) > budget {
            self.job.buy = false;
            self.say(
                acts,
                format!(
                    "crafting: {} x {} costs more than {}% of the money, gathering instead",
                    count, item, self.job.max_spend_pct
                ),
            );
            return;
        }
        if self.sent_ms != 0 && io.now_ms.saturating_sub(self.sent_ms) < WAIT_MS {
            // nothing comes back from a buy that worked; a refusal or a quiet bag ends the wait
            if let Some((err, _)) = io.refused {
                self.say(acts, format!("crafting: the buy was refused (error {err})"));
                self.job.buy = false; // try gathering instead
                self.sent_ms = 0;
                self.tries = 0;
            }
            return;
        }
        self.tries += 1;
        if self.tries > MAX_TRIES {
            self.job.buy = false;
            self.tries = 0;
            self.sent_ms = 0;
            return;
        }
        self.sent_ms = io.now_ms;
        acts.push(Act::Buy { npc, item, count });
    }

    /// In reach of a gather doodad that yields the material.
    fn at_gather(
        &mut self,
        io: &Input<'_>,
        acts: &mut Vec<Act>,
        item: u32,
        doodad: u32,
        pos: [f32; 3],
        skill: u32,
    ) {
        if dist2d(io.pos, pos) > REACH_M {
            acts.push(Act::Travel {
                x: pos[0],
                y: pos[1],
            });
            return;
        }
        if self.sent_ms != 0 && io.now_ms.saturating_sub(self.sent_ms) < WAIT_MS {
            if let Some((err, _)) = io.refused {
                self.say(
                    acts,
                    format!("crafting: the gather was refused (error {err})"),
                );
                self.give_up_material(acts, item);
            }
            return;
        }
        self.tries += 1;
        if self.tries > MAX_TRIES {
            self.give_up_material(acts, item);
            return;
        }
        self.sent_ms = io.now_ms;
        acts.push(Act::StopMotion);
        acts.push(Act::Face {
            x: pos[0],
            y: pos[1],
        });
        acts.push(Act::Gather { skill, doodad });
    }

    /// The material cannot be gathered either: the job is over.
    fn give_up_material(&mut self, acts: &mut Vec<Act>, item: u32) {
        self.job.gather = false;
        self.sent_ms = 0;
        self.tries = 0;
        self.fail(acts, format!("crafting: cannot gather {item} either"));
    }

    fn bench(&mut self, io: &Input<'_>, acts: &mut Vec<Act>) {
        self.need = Need::Bench;
        // a material may have gone missing since the last cast (the batch ate it, a stack was
        // moved): back to the supply phase before casting into a refusal
        if let Some((item, _count)) = self.missing(io) {
            self.phase = Phase::Supply;
            self.tries = 0;
            self.sent_ms = 0;
            self.need = Need::Material { item };
            return;
        }
        let Some((obj, pos)) = io.bench else {
            // the bench stream has not come in yet; the goal walks to the nearest spawn
            if let Some(spawn) = io.bench_spawn {
                acts.push(Act::Travel {
                    x: spawn[0],
                    y: spawn[1],
                });
                return;
            }
            if self.sent_ms != 0 && io.now_ms.saturating_sub(self.sent_ms) > 2 * WAIT_MS {
                self.fail(acts, "crafting: no bench in reach".into());
            } else if self.sent_ms == 0 {
                self.sent_ms = io.now_ms;
            }
            return;
        };
        if dist2d(io.pos, pos) > REACH_M {
            acts.push(Act::Travel {
                x: pos[0],
                y: pos[1],
            });
            return;
        }
        if self.casts >= MAX_CASTS {
            self.fail(
                acts,
                format!(
                    "crafting: the cast of {} was not answered {} times",
                    self.job.craft.name, MAX_CASTS
                ),
            );
            return;
        }
        self.casts += 1;
        self.cast_from = io.product_held;
        self.sent_ms = io.now_ms;
        self.phase = Phase::Crafting;
        self.need = Need::Nothing;
        acts.push(Act::StopMotion);
        acts.push(Act::Face {
            x: pos[0],
            y: pos[1],
        });
        acts.push(Act::Craft {
            craft: self.job.craft.id,
            bench: obj,
        });
    }

    fn crafting(&mut self, io: &Input<'_>, acts: &mut Vec<Act>) {
        if io.product_held > self.cast_from {
            // the batch runs on its own; the next Supply sees what is still missing
            self.phase = Phase::Supply;
            self.tries = 0;
            self.sent_ms = 0;
            self.need = Need::Nothing;
            return;
        }
        if let Some((err, _)) = io.refused {
            self.say(
                acts,
                format!("crafting: the craft was refused (error {err})"),
            );
            self.phase = Phase::Bench;
            self.need = Need::Bench;
            self.sent_ms = 0;
            return;
        }
        if io.now_ms.saturating_sub(self.sent_ms) > WAIT_MS {
            self.say(acts, "crafting: the cast was silent, trying again".into());
            self.phase = Phase::Bench;
            self.need = Need::Bench;
            self.sent_ms = 0;
        }
    }

    fn fail(&mut self, acts: &mut Vec<Act>, why: String) {
        self.need = Need::Nothing;
        self.failed = true;
        self.say(acts, why);
        acts.push(Act::StopMotion);
    }

    fn say(&mut self, acts: &mut Vec<Act>, text: String) {
        if self.said.as_ref() != Some(&text) {
            self.said = Some(text.clone());
            acts.push(Act::Say(text));
        }
    }
}

/// The goal: craft the configured item at a bench. See the module docs.
#[derive(Debug, Default)]
pub struct Crafting {
    machine: Option<Machine>,
    /// The item an `act` command named (it overrides the configured one).
    args_item: Option<u32>,
}

impl Crafting {
    /// A fresh goal with the arguments somebody started it with (an `item` argument overrides
    /// the configured one).
    pub fn new(args: Option<&crate::bot::cmd::GoalArgs>) -> Crafting {
        Crafting {
            machine: None,
            args_item: args.and_then(|a| a.item),
        }
    }

    /// Called once when the brain picks the goal.
    pub fn start(&mut self, ctx: &mut Ctx<'_>) {
        let Some(job) = self.job(ctx) else {
            return;
        };
        ctx.log.say(format!(
            "crafting: working {} ({} of {} in the bag, {} wanted)",
            job.craft.name,
            job.craft.product.0,
            ctx.state.item_count(job.craft.product.0).max(0),
            job.target
        ));
        self.machine = Some(Machine::new(job, ctx.now_ms));
    }

    fn job(&self, ctx: &Ctx<'_>) -> Option<Job> {
        let cfg = &ctx.cfg.crafting;
        if !cfg.enabled && self.args_item.is_none() {
            return None;
        }
        let item = self.args_item.or(Some(cfg.item))?;
        let craft = ctx.world.craft_for_product(item)?.clone();
        Some(Job {
            craft,
            target: cfg.count.max(1),
            buy: cfg.buy_materials,
            gather: cfg.gather_materials,
            max_spend_pct: cfg.max_spend_pct,
        })
    }

    /// One tick.
    pub fn tick(&mut self, ctx: &mut Ctx<'_>) -> GoalStatus {
        let Some(machine) = self.machine.as_mut() else {
            return GoalStatus::Failed(FailReason::Other("no craft configured"));
        };
        if ctx.state.me.dead {
            return GoalStatus::Running;
        }
        // what the machine wants, gathered out of the state and the world. The first short
        // material is computed here too (the same rule the machine applies): on the tick the
        // need is not known yet, the sources must already be there.
        let product = machine.job().craft.product.0;
        let materials: SmallVec<[(u32, u32); 4]> =
            machine.job().craft.materials.iter().copied().collect();
        let first_short = materials.iter().copied().find_map(|(item, n)| {
            let have = ctx.state.item_count(item).max(0) as u32;
            (have < n).then_some(item)
        });
        let mut sources = SmallVec::<[Source; 4]>::new();
        if let Some(item) = first_short {
            sources.push(source_of(ctx, item));
        }
        let benches: SmallVec<[u32; 8]> = machine.job().craft.benches.iter().copied().collect();
        let bench = nearest_bench(ctx, &benches);
        let bench_spawn = bench
            .is_none()
            .then(|| nearest_bench_spawn(ctx, &benches, ctx.state.me.pos))
            .flatten();
        let wait = machine.wait_started_ms();
        let refused = if wait != 0 {
            ctx.state.econ.error_since(wait)
        } else {
            None
        };
        let status = {
            let io = Input {
                now_ms: ctx.now_ms,
                pos: ctx.state.me.pos,
                product_held: ctx.state.item_count(product),
                money: ctx.state.me.money,
                held: &|item| ctx.state.item_count(item),
                sources: &sources,
                bench,
                bench_spawn,
                refused,
            };
            let (acts, status) = machine.step(&io);
            apply(ctx, acts);
            status
        };
        if status != GoalStatus::Running {
            ctx.motion.stop();
        }
        status
    }

    /// Called when the goal ends, fails or is interrupted.
    pub fn stop(&mut self, ctx: &mut Ctx<'_>) {
        self.machine = None;
        ctx.motion.stop();
    }

    pub fn describe(&self, out: &mut String) {
        match &self.machine {
            Some(m) => {
                out.push_str("crafting: ");
                out.push_str(&m.job().craft.name);
            }
            None => out.push_str("crafting: idle"),
        }
    }

    /// What the web UI shows while the goal runs.
    pub fn activity(&self, moving: bool, fighting: bool) -> Activity {
        if fighting {
            Activity::Fighting
        } else if moving {
            Activity::Traveling
        } else {
            Activity::Idle
        }
    }
}

/// Carries out what the machine asked for.
fn apply(ctx: &mut Ctx<'_>, acts: Vec<Act>) {
    for act in acts {
        match act {
            Act::Say(text) => ctx.log.say(text),
            Act::Travel { x, y } => ctx.travel(x, y, WALK_RADIUS_M, Pace::Run),
            Act::StopMotion => {
                if ctx.motion.is_moving() {
                    ctx.motion.stop();
                }
            }
            Act::Face { x, y } => ctx.motion.face(x, y),
            Act::Buy { npc, item, count } => ctx.send(cs::buy_items(
                npc,
                &[cs::BuyItem {
                    item,
                    grade: 0,
                    count: count as i32,
                    currency: cs::SHOP_MONEY,
                }],
            )),
            Act::Gather { skill, doodad } => {
                ctx.send(cs::start_skill_doodad(skill, ctx.state.me.obj, doodad))
            }
            Act::Craft { craft, bench } => ctx.send(cs::execute_craft(craft, bench, 1)),
        }
    }
}

/// How the bot gets `item`: the nearest merchant and gather spot in view, and the nearest spawns
/// to walk to when nothing is in view.
fn source_of(ctx: &Ctx<'_>, item: u32) -> Source {
    let me = ctx.state.me.pos;
    let mut src = Source {
        item,
        ..Source::default()
    };
    let price = ctx.world.item_facts(item).map_or(0, |f| f.price);
    let sellers = ctx.world.item_sellers(item);
    if !sellers.is_empty() {
        src.merchant = ctx
            .state
            .units
            .iter()
            .filter(|(_, u)| u.kind == UnitKind::Npc && sellers.contains(&u.id) && !u.dead())
            .map(|(&obj, u)| (obj, u.id, u.pos, dist2d(u.pos, me)))
            .min_by(|a, b| a.3.total_cmp(&b.3))
            .map(|(obj, template, pos, _)| (obj, pos, template, price));
        src.merchant_spawn = sellers
            .iter()
            .filter_map(|t| {
                ctx.world
                    .nearest_npc_spawn(*t, Vec3::new(me[0], me[1], me[2]))
            })
            .min_by(|a, b| {
                let d = |v: &Vec3| (v.x - me[0]).hypot(v.y - me[1]);
                d(a).total_cmp(&d(b))
            })
            .map(|v| [v.x, v.y]);
    }
    let sources = ctx.world.gather_doodads(item);
    if !sources.is_empty() {
        src.gather = ctx
            .state
            .doodads
            .iter()
            .filter(|(_, d)| sources.contains(&d.template))
            .map(|(&obj, d)| (obj, d.pos, d.template, dist2d(d.pos, me)))
            .min_by(|a, b| a.3.total_cmp(&b.3))
            .map(|(obj, pos, template, _)| {
                (obj, pos, template, ctx.world.doodad_use_skill(template))
            });
        src.gather_spawn = sources
            .iter()
            .filter_map(|t| {
                ctx.world
                    .nearest_doodad_spawn(*t, Vec3::new(me[0], me[1], me[2]))
            })
            .min_by(|a, b| {
                let d = |v: &Vec3| (v.x - me[0]).hypot(v.y - me[1]);
                d(a).total_cmp(&d(b))
            })
            .map(|v| [v.x, v.y]);
    }
    src
}

/// The nearest bench doodad in view that offers the recipe (any of `benches`).
fn nearest_bench(ctx: &Ctx<'_>, benches: &[u32]) -> Option<(u32, [f32; 3])> {
    let me = ctx.state.me.pos;
    ctx.state
        .doodads
        .iter()
        .filter(|(_, d)| benches.contains(&d.template))
        .map(|(&obj, d)| (obj, d.pos, dist2d(d.pos, me)))
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(obj, pos, _)| (obj, pos))
}

/// The nearest spawn of any bench of the recipe, for the walk when none is in view.
fn nearest_bench_spawn(ctx: &Ctx<'_>, benches: &[u32], me: [f32; 3]) -> Option<[f32; 2]> {
    benches
        .iter()
        .filter_map(|t| {
            ctx.world
                .nearest_doodad_spawn(*t, Vec3::new(me[0], me[1], me[2]))
        })
        .min_by(|a, b| {
            let d = |v: &Vec3| (v.x - me[0]).hypot(v.y - me[1]);
            d(a).total_cmp(&d(b))
        })
        .map(|v| [v.x, v.y])
}

/// The brain's score: the base while the work is not done (the goal is ended by its own Done
/// and restarted by the brain until the count is held); 0 when the goal is not configured or
/// nothing is left to make.
pub fn score(ctx: &Ctx<'_>, base: f32) -> f32 {
    if base <= 0.0 {
        return 0.0;
    }
    let cfg = &ctx.cfg.crafting;
    let Some(craft) = ctx.world.craft_for_product(cfg.item) else {
        return 0.0;
    };
    let held = ctx.state.item_count(craft.product.0).max(0);
    if held >= i64::from(cfg.count.max(1)) {
        0.0
    } else {
        base
    }
}

/// Whether the goal may run at all (it needs a configured recipe that the data knows).
pub fn unavailable(ctx: &Ctx<'_>) -> Option<&'static str> {
    let cfg = &ctx.cfg.crafting;
    if !cfg.enabled {
        Some("[crafting] enabled is switched off")
    } else if cfg.item == 0 {
        Some("[crafting] item is not set")
    } else if ctx.world.craft_for_product(cfg.item).is_none() {
        Some("no recipe produces [crafting] item")
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
