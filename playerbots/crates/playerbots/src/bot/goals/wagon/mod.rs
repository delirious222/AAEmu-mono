//! Wagon: summon a farm wagon, drive it along the road and park it at the destination.
//!
//! The land twin of the sail goal: the same slave packets summon, board and despawn the vehicle,
//! but a wagon is client-driven, so the drive ([`machine`]) owns the wagon's transform and sends
//! it as `CSMoveUnit` move type 2 packets (`cs::vehicle_move`), reconciled against the server's
//! `UnitMoved` echo. The goal never mints the summon item: a bot drives only when its bag already
//! holds one (loot, a vendor, a trade) — no GM line is sent, ever.
//!
//! The goal is never picked by the brain's scoring (its score is always 0): a bot has no
//! destination of its own to drive to. It runs when something hands it one — the trade run's
//! overland leg (`start_passage`, the same embedding the sail passage uses), the passenger
//! dispatch, or the operator's `act` command with a `dest` argument ([`GoalArgs::dest`]). With
//! no destination the tick fails at once.
//!
//! Switched off unless `[behavior] land_vehicles` is on; the wagon to drive and the cruise speed
//! are `[wagons] item` and `[wagons] speed` ([`crate::config::WagonsCfg`]).

mod machine;
#[cfg(test)]
mod tests;

use aa_proto::cs;
use aa_world::World;
use pb_web::Activity;

use crate::bot::cmd::GoalArgs;
use crate::bot::ctx::Ctx;
use crate::bot::motion::{MotionStatus, Pace};
use crate::bot::nav::planner::{plan, PlanSpec, INLINE_MAX_EXPANSIONS};
use crate::bot::state::BotState;
use crate::config::BehaviorCfg;
use crate::roster::Temperament;

use self::machine::{Act, Input, Machine, Ops, Pick};
use super::{FailReason, GoalStatus};

/// A bot drives at most once in this long (bot clock milliseconds).
const COOLDOWN_MS: u64 = 20 * 60_000;
/// A driving bot announces its free passenger seats this often.
const OFFER_EVERY_MS: u64 = 10_000;
/// A bot that has been online for less than this does not drive yet.
const SETTLE_MS: u64 = 2 * 60_000;
/// Hit points (percent) below which a bot does not set out.
const MIN_HP_PCT: u8 = 60;

/// Summon a wagon and drive it. See the module docs.
#[derive(Debug, Default)]
pub struct Wagon {
    /// The destination the goal was started with.
    dest: Option<[f32; 2]>,
    trip: Option<Box<Machine>>,
}

impl Wagon {
    /// A fresh goal with the arguments somebody started it with (`dest` is where to drive).
    pub fn new(args: Option<Box<GoalArgs>>) -> Wagon {
        Wagon {
            dest: args.as_deref().and_then(|a| a.dest),
            trip: None,
        }
    }

    /// Called once when the brain picks the goal.
    pub fn start(&mut self, ctx: &mut Ctx<'_>) {
        let Some(dest) = self.dest else {
            return;
        };
        let route = plan_route(ctx, dest);
        let Some(route) = route else {
            ctx.log.say("wagon: no road there");
            return;
        };
        ctx.state.vehicle.sailor_mut().active = true;
        self.trip = Some(Box::new(Machine::new(ctx.now_ms, ctx.state.me.pos, route)));
        ctx.log
            .say(format!("wagon: driving to {:.0}, {:.0}", dest[0], dest[1]));
    }

    /// Starts the goal as an embedded passage (the trade run's overland leg): a drive to `dest`
    /// that begins right away, ignoring the settle and cooldown checks (the caller decided).
    pub fn start_passage(&mut self, ctx: &mut Ctx<'_>, dest: [f32; 2]) {
        self.dest = Some(dest);
        self.start(ctx);
    }

    /// One tick.
    pub fn tick(&mut self, ctx: &mut Ctx<'_>) -> GoalStatus {
        let Some(machine) = self.trip.as_mut() else {
            return GoalStatus::Failed(FailReason::Other("not started"));
        };
        if !ctx.cfg.behavior.land_vehicles {
            return GoalStatus::Failed(FailReason::Other("land vehicles are switched off"));
        }
        if self.dest.is_none() {
            return GoalStatus::Failed(FailReason::Other("no destination to drive to"));
        }
        let Some(pick) = pick_for(ctx) else {
            return GoalStatus::Failed(FailReason::Other("no wagon summon item in the bag"));
        };
        let world = ctx.world;
        let mut acts = Vec::new();
        let status = {
            let ops = RealOps { world };
            let io = input(
                ctx.state,
                ctx.now_ms,
                ctx.motion.status(),
                &pick,
                ctx.cfg.wagons.speed,
            );
            machine.step(&io, &ops, &mut acts)
        };
        apply(ctx, acts);
        if machine.underway() {
            self.offer_seats(ctx);
        }
        status
    }

    /// A driving bot with free passenger seats tells the coordinator, so a walker headed the
    /// same way can hitch a lift (the wagon is boarded only when it stands or crawls).
    fn offer_seats(&self, ctx: &mut Ctx<'_>) {
        let Some(sailor) = ctx.state.vehicle.sailor() else {
            return;
        };
        let Some(boat) = sailor.boat.as_ref() else {
            return;
        };
        if !sailor.seat.is_some_and(|s| s.parent == boat.obj) {
            return;
        }
        if ctx.now_ms < ctx.state.wagon_offer_ms {
            return;
        }
        let Some(car) = ctx.state.units.get(&boat.obj) else {
            return;
        };
        let Some(template) = ctx.world.travel().boats.slave_template(boat.template) else {
            return;
        };
        let seats = template.passenger_seats().saturating_sub(1);
        if seats == 0 {
            return;
        }
        let dest = self.dest.unwrap_or([car.pos[0], car.pos[1]]);
        ctx.state.wagon_offer_ms = ctx.now_ms + OFFER_EVERY_MS;
        ctx.coord.offer_ride(crate::bot::coordinator::RideOffer {
            bot: ctx.state.me.obj,
            vehicle: boat.obj,
            at: [car.pos[0], car.pos[1]],
            dest,
            seats,
        });
    }

    /// Called when the goal ends, fails or is interrupted: leaves the seat and despawns the
    /// wagon.
    pub fn stop(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(mut machine) = self.trip.take() {
            let mut acts = Vec::new();
            {
                if let Some(pick) = pick_for(ctx) {
                    let io = input(
                        ctx.state,
                        ctx.now_ms,
                        ctx.motion.status(),
                        &pick,
                        ctx.cfg.wagons.speed,
                    );
                    machine.stop(&io, &mut acts);
                }
            }
            apply(ctx, acts);
            let now = ctx.now_ms;
            let sailor = ctx.state.vehicle.sailor_mut();
            sailor.active = false;
            sailor.last_trip_end_ms = now.max(1);
            sailor.trips = sailor.trips.saturating_add(u16::from(machine.began));
        }
        ctx.motion.stop();
    }

    /// The goal does not own the combat controller: a fight pauses the drive (the brain's rule).
    pub fn owns_combat(&self) -> bool {
        false
    }

    /// The activity the web UI shows while the goal runs.
    pub fn activity(&self, moving: bool, fighting: bool) -> Activity {
        if fighting {
            Activity::Fighting
        } else if moving {
            Activity::Traveling
        } else {
            Activity::Idle
        }
    }

    /// Appends a one-line description of what the goal is doing to `out`.
    pub fn describe(&self, out: &mut String) {
        out.push_str("wagon");
        if let (Some(_), Some(dest)) = (&self.trip, self.dest) {
            out.push_str(&format!(": driving to {:.0}, {:.0}", dest[0], dest[1]));
        }
    }
}

/// The goal's weight before the situation is looked at: 0 — the brain never picks the goal on its
/// own (see the module docs).
pub fn base_weight(_behavior: &BehaviorCfg, _temper: &Temperament) -> f32 {
    0.0
}

/// The score of the goal for this tick: always 0. Something hands the bot a destination.
pub fn score(_ctx: &Ctx<'_>, _base: f32) -> f32 {
    0.0
}

/// The wagon to drive: the configured `[wagons] item` when the bag holds it, else any wagon
/// scroll the bag holds — and only wagons the world data knows a driver seat of.
pub fn pick_for(ctx: &Ctx<'_>) -> Option<Pick> {
    pick_scroll(ctx.world, ctx.cfg.wagons.item, |item| {
        ctx.state.item_count(item) > 0
    })
}

/// [`pick_for`] against a plain bag lookup (the pure form, for the tests and the other goals).
pub fn pick_scroll(world: &World, configured: u32, holds: impl Fn(u32) -> bool) -> Option<Pick> {
    let boats = &world.travel().boats;
    let scroll = if configured != 0 {
        boats
            .wagons()
            .iter()
            .find(|s| holds(s.item))
            .or_else(|| boats.wagon_scroll(configured))
    } else {
        boats.wagons().iter().find(|s| holds(s.item))
    }?;
    let boat = boats.slave_template(scroll.slave)?;
    if boat.has_driver_seat() {
        Some(Pick {
            item: scroll.item,
            skill: scroll.skill.id,
            cast_ms: scroll.skill.cast_ms,
            slave: scroll.slave,
        })
    } else {
        None
    }
}

/// Whether a wagon drive makes sense for this bot right now (the trade run and the passenger
/// dispatch ask before they hand a destination over): switched on, settled, healthy, in the main
/// world, off its cooldown.
pub fn ready(ctx: &Ctx<'_>) -> bool {
    if !ctx.cfg.behavior.land_vehicles
        || ctx.state.place.in_instance()
        || ctx.now_ms < SETTLE_MS
        || ctx.state.me.hp_pct() < MIN_HP_PCT
    {
        return false;
    }
    if let Some(s) = ctx.state.vehicle.sailor() {
        if s.last_trip_end_ms != 0 && ctx.now_ms < s.last_trip_end_ms + COOLDOWN_MS {
            return false;
        }
    }
    true
}

/// The road from where the bot stands to `dest`, on the navigation mesh (an inline search: the
/// drive begins at once, and the wagon route is no longer than a walk's).
fn plan_route(ctx: &Ctx<'_>, dest: [f32; 2]) -> Option<Vec<(f32, f32)>> {
    let me = ctx.state.me.pos;
    let mesh = ctx
        .state
        .place
        .world_name()
        .and_then(|w| ctx.world.nav_of(w))?;
    let r = plan(
        &mesh,
        &PlanSpec {
            from: me,
            to: [dest[0], dest[1], me[2]],
            max_expansions: INLINE_MAX_EXPANSIONS,
            penalties: Vec::new(),
            terrain: true,
        },
        &|x, y| ctx.world.ground_z(x, y),
    );
    match r {
        aa_world::nav::PathResult::Found(p) | aa_world::nav::PathResult::Partial(p) => Some(
            p.points
                .iter()
                .map(|c| (c.x, c.y))
                .chain(std::iter::once((dest[0], dest[1])))
                .collect(),
        ),
        _ => None,
    }
}

/// What the bot knows this tick, for the state machine.
fn input<'a>(
    st: &'a BotState,
    now_ms: u64,
    motion: MotionStatus,
    pick: &'a Pick,
    speed: f32,
) -> Input<'a> {
    let sailor = st.vehicle.sailor();
    let car_seen = sailor
        .and_then(|s| s.boat.as_ref())
        .and_then(|b| st.units.get(&b.obj))
        .map(|u| u.pos);
    Input {
        now_ms,
        pos: st.me.pos,
        pick: *pick,
        held: st.find_item(pick.item).map(|(_, i)| (i.id, i.template)),
        sailor,
        motion,
        errors: st.errors.as_slice(),
        speed,
        car_seen,
    }
}

/// Carries out what the machine asked for.
fn apply(ctx: &mut Ctx<'_>, acts: Vec<Act>) {
    let me = ctx.state.me.obj;
    for act in acts {
        match act {
            Act::Say(text) => ctx.log.say(text),
            Act::Travel { x, y, radius } => ctx.travel(x, y, radius, Pace::Run),
            Act::StopMotion => ctx.motion.stop(),
            Act::Sync(pos) => ctx.motion.teleported(pos),
            Act::Pin => {
                if let Some(pin) = ctx.motion.pin(ctx.now_ms, false) {
                    ctx.send(pin);
                }
            }
            Act::Summon {
                skill,
                item,
                template,
            } => ctx.send(cs::start_skill_item(skill, me, item, template, me)),
            Act::Bind(tl) => ctx.send(cs::bind_slave(tl)),
            Act::Discard(tl) => ctx.send(cs::discard_slave(tl)),
            Act::Despawn(obj) => ctx.send(cs::despawn_slave(obj)),
            Act::Drive {
                obj,
                pos,
                yaw,
                speed,
            } => ctx.send(cs::vehicle_move(obj, ctx.now_ms as u32, pos, yaw, speed)),
        }
    }
}

/// The machine's view of the world: the ground under the wagon.
struct RealOps<'a> {
    world: &'a World,
}

impl Ops for RealOps<'_> {
    fn ground(&self, x: f32, y: f32) -> Option<f32> {
        self.world.ground_z(x, y)
    }
}
