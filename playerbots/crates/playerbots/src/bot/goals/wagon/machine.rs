//! The wagon drive: the pure state machine behind the [`wagon`](super) goal.
//!
//! The twin of the sailing trip ([`super::super::sail::machine`]): the same slave packets
//! summon, board and despawn, but the driver's client owns the vehicle's movement, so this
//! machine drives the car itself — it integrates the wagon along the navigation-mesh route the
//! goal planned and sends it as `CSMoveUnitPacket` move type 2 (`cs::vehicle_move`), keeping the
//! bot's motion controller in step with [`Act::Sync`]. Nothing here talks to the server on its
//! own: an [`Input`] goes in, [`Act`]s come out, so the whole drive is tested against a scripted
//! world (the tests at the bottom drive a real [`Sailor`] through `VehicleState::on_event`, the
//! same way the goal's bot task feeds events in).
//!
//! ```text
//! Gear ─ holds a summon item? ─► Summon ─► Board ─► Drive ─► Arrive
//!   └────────────────────────────► Abort ◄─────── (refused, stuck, silent) ◄──────┘
//! ```
//!
//! The sail trip's rule holds here too: every end of the goal passes through [`Machine::stop`],
//! which leaves the seat and despawns the wagon, so no vehicle is left behind.

use crate::bot::goals::{FailReason, GoalStatus};
use crate::bot::motion::MotionStatus;
use crate::bot::state::StateError;
use crate::bot::vehicle::follow::{guide, Params};
use crate::bot::vehicle::{wrap_pi, Sailor};
use aa_world::travel::DRIVER_POINT;

/// The whole drive takes at most this long (bot clock).
pub const TOTAL_MS: u64 = 15 * 60_000;
/// The server answers a summon cast within this, plus the cast time.
const SUMMON_EXTRA_MS: u64 = 10_000;
/// A stale wagon from before is cleared in rounds of this length.
const STALE_EVERY_MS: u64 = 4_000;
/// At most this many stale-clearing rounds before the drive gives up.
const STALE_ROUNDS: u8 = 4;
/// The bot walks to the wagon and binds it within this distance.
const BIND_REACH_M: f32 = 3.5;
/// Binds (and the leaving discards) are retried this often while waiting for the server.
const BIND_RETRY_MS: u64 = 2_500;
/// At most this many binds before the drive gives up.
const MAX_BINDS: u8 = 3;
/// Metres from the destination the wagon is parked at.
const ARRIVE_M: f32 = 3.0;
/// The wagon accelerates by this many m/s each second, and brakes by three.
const ACCEL_MPS2: f32 = 2.0;
/// The wagon's biggest turn rate, in rad/s. The server's move guard only checks the speed, and
/// the route's corners are navigation-mesh corners: sharp enough to need a real turn rate.
const TURN_RATE: f32 = 1.5;
/// A drive that advances less than this over [`STUCK_WINDOW_MS`] while the route goes on aborts.
const STUCK_MOVE_M: f32 = 2.0;
const STUCK_WINDOW_MS: u64 = 10_000;
/// A despawn that nobody answers is retried after this long.
const DESPAWN_RETRY_MS: u64 = 5_000;
/// At most this many despawn tries before the drive ends anyway.
const MAX_DESPAWNS: u8 = 3;
/// The seat is left at most at this speed (the 1.2 client refuses the discard above 5 m/s).
const LEAVE_SPEED_MPS: f32 = 4.0;
/// How far ahead on the route the wagon aims (metres), and how close a waypoint counts as reached.
const LOOKAHEAD_M: f32 = 10.0;
const WAYPOINT_M: f32 = 3.0;
/// The driver's client owns the wagon's transform, but the server echoes where it let the wagon
/// be: a commanded position farther than this from the echo is snapped back (the wagon was
/// blocked, or the server corrected it), and the stuck check then sees no progress.
const DRIFT_M: f32 = 10.0;

/// What the bot knows of the summon item it drives (from the world data's wagon scrolls).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pick {
    /// The summon item template.
    pub item: u32,
    /// The skill using the item casts.
    pub skill: u32,
    /// The skill's cast time, in milliseconds.
    pub cast_ms: u32,
    /// The summoned slave template (the wagon itself).
    pub slave: u32,
}

/// What the machine asks the bot to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Say(String),
    /// Start (or restart) the on-foot walk to the wagon.
    Travel {
        x: f32,
        y: f32,
        radius: f32,
    },
    StopMotion,
    /// Puts the motion controller where the wagon is (the driver rides along).
    Sync([f32; 3]),
    /// An exact move for the position the bot claims, before a range-checked packet.
    Pin,
    /// Cast the summon item's skill on the bot.
    Summon {
        skill: u32,
        item: u64,
        template: u32,
    },
    /// Take the driver's seat.
    Bind(u16),
    /// Leave the seat.
    Discard(u16),
    /// Despawn the wagon (the owner only).
    Despawn(u32),
    /// Drive the wagon: the driver's client owns the vehicle's transform.
    Drive {
        obj: u32,
        pos: [f32; 3],
        yaw: f32,
        speed: f32,
    },
}

/// The machine's view of the world: only the ground matters (the wagon follows the terrain).
pub trait Ops {
    /// The ground height at `(x, y)`, `None` off the known terrain.
    fn ground(&self, x: f32, y: f32) -> Option<f32>;
}

/// What the bot knows this tick.
pub struct Input<'a> {
    /// Bot clock, ms.
    pub now_ms: u64,
    /// The bot's position.
    pub pos: [f32; 3],
    /// The summon item and skill this bot drives.
    pub pick: Pick,
    /// The summon item in the bag: `(item id, template)`.
    pub held: Option<(u64, u32)>,
    /// The vehicle memory (the wagon is recorded there like a boat is).
    pub sailor: Option<&'a Sailor>,
    /// The motion controller's verdict this tick.
    pub motion: MotionStatus,
    /// The errors the server sent since the goal last looked (the goal keeps the cursor).
    pub errors: &'a [(u64, StateError)],
    /// Driving speed, in m/s (`[wagons] speed`).
    pub speed: f32,
    /// Where the server last said the wagon is (the `UnitMoved` echo of the wagon's object;
    /// `None` while nothing was heard).
    pub car_seen: Option<[f32; 3]>,
}

impl Input<'_> {
    /// The newest error of the batch that is a skill result for the summon skill.
    fn summon_error(&self, skill: u32) -> Option<&(u64, StateError)> {
        self.errors.iter().rev().find(|(_, e)| {
            matches!(
                e,
                StateError::Skill { skill: s, .. } if *s == skill
            )
        })
    }
}

/// The phases of a drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Get a summon item.
    Gear,
    /// Cast the summon and wait for the wagon.
    Summon,
    /// Walk to the wagon and take the driver's seat.
    Board,
    /// Drive along the route.
    Drive,
    /// Park, leave the seat, despawn the wagon.
    Arrive,
    /// The way out of a failure (or of a plain stop): clean the world up.
    Abort,
}

/// The car the machine drives: its commanded state (the server obeys the driver's client).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Car {
    pos: [f32; 3],
    yaw: f32,
    speed: f32,
}

/// A drive along `route` from the summon item to the destination. See the module docs.
#[derive(Debug)]
pub struct Machine {
    phase: Phase,
    started_ms: u64,
    /// The route the wagon follows, from where the bot stood when it was planned.
    route: Vec<(f32, f32)>,
    /// Index of the leg the wagon is on (from `route[leg]` to `route[leg + 1]`).
    leg: usize,
    car: Car,
    /// Bot clock of the last summon cast, bind, discard or despawn (0 = none yet in the phase).
    sent_ms: u64,
    /// Tries of the current packet (casts, binds, despawns, stale rounds).
    tries: u8,
    /// Bot clock of the last stale-wagon clearing round.
    stale_ms: u64,
    /// Bot clock of the last drive packet (the integration step's clock).
    drive_ms: u64,
    /// Bot clock of the last stuck check.
    stuck_ms: u64,
    /// Where the wagon was at the stuck check.
    stuck_pos: [f32; 2],
    /// The failure `Abort` works off; `None` on a plain stop.
    fail: Option<FailReason>,
    /// The summon worked and the bot drove (the goal counts the trip when this is set).
    pub began: bool,
}

impl Machine {
    /// A drive that starts at `now_ms` from `pos` along `route` (the goal planned it).
    pub fn new(now_ms: u64, pos: [f32; 3], route: Vec<(f32, f32)>) -> Machine {
        Machine {
            phase: Phase::Gear,
            started_ms: now_ms,
            route,
            leg: 0,
            car: Car {
                pos,
                yaw: 0.0,
                speed: 0.0,
            },
            sent_ms: 0,
            tries: 0,
            stale_ms: 0,
            drive_ms: 0,
            stuck_ms: 0,
            stuck_pos: [0.0; 2],
            fail: None,
            began: false,
        }
    }

    /// Whether the bot is on the road (boarding or driving).
    pub fn underway(&self) -> bool {
        matches!(self.phase, Phase::Board | Phase::Drive | Phase::Arrive)
    }

    /// The phase (test access).
    #[cfg(test)]
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// One tick. Appends what the bot should do to `acts`.
    pub fn step(&mut self, io: &Input<'_>, ops: &dyn Ops, acts: &mut Vec<Act>) -> GoalStatus {
        if self.phase != Phase::Arrive && io.now_ms.saturating_sub(self.started_ms) > TOTAL_MS {
            return self.abort(io, acts, FailReason::Timeout);
        }
        // A wagon of an earlier drive (or of a lost track) blocks a new summon until it is gone;
        // the wagon this drive is waiting for is not stale, so the check runs in `Gear` only.
        let stale = io
            .sailor
            .and_then(|s| s.boat.as_ref())
            .filter(|_| self.phase == Phase::Gear)
            .map(|b| (b.tl, b.obj, b.despawning));
        if let Some((tl, obj, despawning)) = stale {
            return self.clear_stale(io, acts, tl, obj, despawning);
        }
        match self.phase {
            Phase::Gear => self.gear(io),
            Phase::Summon => self.summon(io, acts),
            Phase::Board => self.board(io, acts),
            Phase::Drive => self.drive(io, ops, acts),
            Phase::Arrive => self.arrive(io, acts),
            Phase::Abort => self.abort_step(io, acts),
        }
    }

    /// Ends the drive whatever it did: leaves the seat and despawns the wagon. Idempotent.
    pub fn stop(&mut self, io: &Input<'_>, acts: &mut Vec<Act>) {
        self.phase = Phase::Abort;
        self.fail = None;
        self.tries = 0;
        self.sent_ms = 0;
        acts.push(Act::StopMotion);
        self.leave(io, acts);
    }

    /// Records the failure and goes to `Abort`, which cleans the world up before returning it.
    fn abort(&mut self, io: &Input<'_>, acts: &mut Vec<Act>, why: FailReason) -> GoalStatus {
        self.fail = Some(why);
        self.phase = Phase::Abort;
        self.tries = 0;
        self.sent_ms = 0;
        acts.push(Act::StopMotion);
        self.leave(io, acts);
        GoalStatus::Running
    }

    /// Leaves the seat and despawns the wagon.
    fn leave(&mut self, io: &Input<'_>, acts: &mut Vec<Act>) {
        let Some(s) = io.sailor else { return };
        if let Some(seat) = s.seat {
            if let Some(boat) = s.boat.as_ref().filter(|b| b.obj == seat.parent) {
                acts.push(Act::Discard(boat.tl));
            }
        }
        if let Some(boat) = &s.boat {
            if !boat.despawning {
                acts.push(Act::Despawn(boat.obj));
            }
        }
    }

    /// A leftover wagon is cleared: discard and despawn round after round, at most
    /// [`STALE_ROUNDS`], then the drive gives up (a wagon the server refuses to remove is the
    /// server's to reclaim; the bot stops trying and reports).
    fn clear_stale(
        &mut self,
        io: &Input<'_>,
        acts: &mut Vec<Act>,
        tl: u16,
        obj: u32,
        despawning: bool,
    ) -> GoalStatus {
        if io.now_ms.saturating_sub(self.stale_ms) < STALE_EVERY_MS {
            return GoalStatus::Running;
        }
        self.stale_ms = io.now_ms;
        self.tries += 1;
        if self.tries > STALE_ROUNDS {
            return GoalStatus::Failed(FailReason::Other("the old wagon would not go away"));
        }
        acts.push(Act::Discard(tl));
        if !despawning {
            acts.push(Act::Despawn(obj));
        }
        GoalStatus::Running
    }

    fn gear(&mut self, io: &Input<'_>) -> GoalStatus {
        if io.held.is_some() {
            self.phase = Phase::Summon;
            self.sent_ms = 0;
            self.tries = 0;
            return GoalStatus::Running;
        }
        // The summon item comes from the game (loot, a vendor, a trade): a bot without one does
        // not drive. No GM line is sent, ever.
        GoalStatus::Failed(FailReason::Other("no wagon summon item in the bag"))
    }

    fn summon(&mut self, io: &Input<'_>, acts: &mut Vec<Act>) -> GoalStatus {
        if io.sailor.is_some_and(|s| s.live_boat().is_some()) {
            self.began = true;
            self.phase = Phase::Board;
            self.sent_ms = 0;
            self.tries = 0;
            return GoalStatus::Running;
        }
        if let Some((_, StateError::Skill { result, .. })) = io.summon_error(io.pick.skill) {
            let result = *result;
            // A refused summon (water, a slope, something in the way) is retried once: the bot
            // steps on and casts again.
            self.tries += 1;
            self.sent_ms = 0;
            if self.tries > 2 {
                return self.abort(io, acts, FailReason::Other("the summon was refused"));
            }
            acts.push(Act::Say(format!(
                "wagon: the summon was refused ({result}), trying again"
            )));
        }
        if self.sent_ms != 0 {
            if io.now_ms.saturating_sub(self.sent_ms) > u64::from(io.pick.cast_ms) + SUMMON_EXTRA_MS
            {
                return self.abort(io, acts, FailReason::Other("no wagon appeared"));
            }
            return GoalStatus::Running;
        }
        let Some((item, _)) = io.held else {
            return self.abort(io, acts, FailReason::Other("the summon item is gone"));
        };
        acts.push(Act::Pin);
        acts.push(Act::Summon {
            skill: io.pick.skill,
            item,
            template: io.pick.item,
        });
        self.sent_ms = io.now_ms.max(1);
        GoalStatus::Running
    }

    fn board(&mut self, io: &Input<'_>, acts: &mut Vec<Act>) -> GoalStatus {
        let Some(sailor) = io.sailor else {
            return self.abort(io, acts, FailReason::Other("the wagon is gone"));
        };
        let Some(boat) = sailor.live_boat() else {
            return self.abort(io, acts, FailReason::Other("the wagon is gone"));
        };
        // Seated at the driver's point: the drive starts.
        if sailor
            .seat
            .is_some_and(|s| s.parent == boat.obj && s.point == DRIVER_POINT)
        {
            self.phase = Phase::Drive;
            self.drive_ms = io.now_ms;
            self.stuck_ms = io.now_ms;
            self.stuck_pos = [self.car.pos[0], self.car.pos[1]];
            return GoalStatus::Running;
        }
        if matches!(io.motion, MotionStatus::Failed(_)) {
            return self.abort(io, acts, FailReason::Stuck);
        }
        // The wagon stands where it was summoned; the goal pins the bot's record of it when the
        // world event arrived (`Boat.pos`), and otherwise walks from where it stands.
        let at = if boat.pos == [0.0; 3] {
            io.pos
        } else {
            boat.pos
        };
        let d = ((io.pos[0] - at[0]).powi(2) + (io.pos[1] - at[1]).powi(2)).sqrt();
        if d <= BIND_REACH_M {
            if self.sent_ms != 0 && io.now_ms.saturating_sub(self.sent_ms) < BIND_RETRY_MS {
                return GoalStatus::Running;
            }
            self.tries += 1;
            if self.tries > MAX_BINDS {
                return self.abort(io, acts, FailReason::Other("the seat would not open"));
            }
            acts.push(Act::Pin);
            acts.push(Act::Bind(boat.tl));
            self.sent_ms = io.now_ms.max(1);
            return GoalStatus::Running;
        }
        acts.push(Act::Travel {
            x: at[0],
            y: at[1],
            radius: 1.5,
        });
        GoalStatus::Running
    }

    fn drive(&mut self, io: &Input<'_>, ops: &dyn Ops, acts: &mut Vec<Act>) -> GoalStatus {
        let Some(sailor) = io.sailor else {
            return self.abort(io, acts, FailReason::Other("the wagon is gone"));
        };
        let Some(boat) = sailor.live_boat() else {
            return self.abort(io, acts, FailReason::Other("the wagon is gone"));
        };
        // Unseated again (the server detached the bot): the drive is over.
        if !sailor.seat.is_some_and(|s| s.parent == boat.obj) {
            return self.abort(io, acts, FailReason::Other("the seat was lost"));
        }
        let dt = drive_dt(io.now_ms, &mut self.drive_ms);
        // The server's echo is the truth: a wagon that drifted from it was blocked or reset,
        // and is snapped back (the stuck check below then sees no progress).
        if let Some(seen) = io.car_seen {
            let d =
                ((self.car.pos[0] - seen[0]).powi(2) + (self.car.pos[1] - seen[1]).powi(2)).sqrt();
            if d > DRIFT_M {
                self.car.pos = seen;
                self.leg = 0;
            }
        }
        // Steer for the route (pure pursuit, like a boat's helm follows its route); the guide's
        // speed plan rolls the speed up to the cruise, slows for the corners and brakes for the
        // parking spot. The guide steers in the game's yaw (0 = north, positive west); the
        // wagon's transform is the math yaw (0 = east, positive north) — convert once here
        // (math = game + a quarter turn), and keep the car's yaw in the math convention all the
        // way into the `vehicle_move` packet.
        let mut leg = self.leg;
        let g = guide(
            &self.route,
            &mut leg,
            (self.car.pos[0], self.car.pos[1]),
            &Params {
                lookahead: LOOKAHEAD_M,
                reach: WAYPOINT_M,
                arrive: ARRIVE_M,
                rate: TURN_RATE,
                decel: 3.0,
                v_end: 0.0,
                v_min: 0.5,
                horizon: 120.0,
            },
        );
        self.leg = leg;
        let target = wrap_pi(g.target_yaw + std::f32::consts::FRAC_PI_2);
        let arrived = g.arrived;
        let wanted = if arrived {
            0.0
        } else {
            io.speed.max(0.5).min(g.v_limit)
        };
        let turn = wrap_pi(target - self.car.yaw).clamp(-TURN_RATE * dt, TURN_RATE * dt);
        self.car.yaw = wrap_pi(self.car.yaw + turn);
        self.car.speed = if self.car.speed < wanted {
            (self.car.speed + ACCEL_MPS2 * dt).min(wanted)
        } else {
            (self.car.speed - 3.0 * dt).max(wanted)
        };
        if self.car.speed > 0.01 {
            self.car.pos[0] += self.car.yaw.cos() * self.car.speed * dt;
            self.car.pos[1] += self.car.yaw.sin() * self.car.speed * dt;
            self.car.pos[2] = ops
                .ground(self.car.pos[0], self.car.pos[1])
                .unwrap_or(self.car.pos[2]);
        }
        acts.push(Act::Drive {
            obj: boat.obj,
            pos: self.car.pos,
            yaw: self.car.yaw,
            speed: self.car.speed,
        });
        acts.push(Act::Sync(self.car.pos));
        if arrived && self.car.speed <= 0.01 {
            self.phase = Phase::Arrive;
            self.sent_ms = 0;
            self.tries = 0;
            return GoalStatus::Running;
        }
        // Stuck: the wagon is asked to move but does not advance (a tree, a wall, a slope). The
        // server's echo is what counts — the commanded position keeps integrating even when the
        // wagon is pinned, and is snapped back every few ticks.
        if io.now_ms.saturating_sub(self.stuck_ms) > STUCK_WINDOW_MS {
            let here = io
                .car_seen
                .unwrap_or([self.car.pos[0], self.car.pos[1], self.car.pos[2]]);
            let moved = ((here[0] - self.stuck_pos[0]).powi(2)
                + (here[1] - self.stuck_pos[1]).powi(2))
            .sqrt();
            if moved < STUCK_MOVE_M && !arrived {
                return self.abort(io, acts, FailReason::Stuck);
            }
            self.stuck_ms = io.now_ms;
            self.stuck_pos = [here[0], here[1]];
        }
        GoalStatus::Running
    }

    fn arrive(&mut self, io: &Input<'_>, acts: &mut Vec<Act>) -> GoalStatus {
        let Some(sailor) = io.sailor else {
            return GoalStatus::Done;
        };
        let Some(boat) = &sailor.boat else {
            // The wagon is gone (the server removed it): the drive is over.
            return GoalStatus::Done;
        };
        // Still seated: brake, then leave (the 1.2 client refuses the discard above 5 m/s).
        if sailor.seat.is_some_and(|s| s.parent == boat.obj) {
            if self.car.speed > LEAVE_SPEED_MPS {
                self.car.speed = 0.0;
                acts.push(Act::Drive {
                    obj: boat.obj,
                    pos: self.car.pos,
                    yaw: self.car.yaw,
                    speed: 0.0,
                });
                return GoalStatus::Running;
            }
            if self.sent_ms == 0 || io.now_ms.saturating_sub(self.sent_ms) > BIND_RETRY_MS {
                self.tries += 1;
                if self.tries > MAX_BINDS {
                    return self.abort(io, acts, FailReason::Other("the seat would not let go"));
                }
                acts.push(Act::Discard(boat.tl));
                self.sent_ms = io.now_ms.max(1);
            }
            return GoalStatus::Running;
        }
        // Out of the seat: despawn, then the drive is done.
        if !boat.despawning
            && (self.sent_ms == 0 || io.now_ms.saturating_sub(self.sent_ms) > DESPAWN_RETRY_MS)
        {
            self.tries += 1;
            if self.tries > MAX_DESPAWNS {
                acts.push(Act::Say("wagon: the wagon stayed behind".into()));
                return GoalStatus::Done;
            }
            acts.push(Act::Despawn(boat.obj));
            self.sent_ms = io.now_ms.max(1);
        }
        GoalStatus::Running
    }

    fn abort_step(&mut self, io: &Input<'_>, acts: &mut Vec<Act>) -> GoalStatus {
        let Some(sailor) = io.sailor else {
            return fail_now(self.fail);
        };
        if sailor.boat.is_none() && sailor.seat.is_none() {
            return fail_now(self.fail);
        }
        // The cleanup is bounded: a world that refuses every packet for half a minute ends the
        // goal anyway (the server also removes a slave whose owner logs out).
        if io.now_ms.saturating_sub(self.started_ms) > TOTAL_MS + 30_000 {
            return fail_now(self.fail);
        }
        if io.now_ms.saturating_sub(self.sent_ms.max(1)) < BIND_RETRY_MS {
            return GoalStatus::Running;
        }
        self.leave(io, acts);
        self.sent_ms = io.now_ms.max(1);
        GoalStatus::Running
    }
}

fn fail_now(why: Option<FailReason>) -> GoalStatus {
    GoalStatus::Failed(why.unwrap_or(FailReason::Other("the drive was stopped")))
}

/// The integration step of the drive, in seconds: the brain ticks at 250 ms while the bot is on
/// a vehicle (`VehicleState::fast_tick`), and the first step after boarding is a quarter second.
fn drive_dt(now_ms: u64, last: &mut u64) -> f32 {
    let dt = if *last == 0 {
        0.24
    } else {
        now_ms.saturating_sub(*last).min(1_000) as f32 / 1_000.0
    };
    *last = now_ms;
    dt.max(0.01)
}
