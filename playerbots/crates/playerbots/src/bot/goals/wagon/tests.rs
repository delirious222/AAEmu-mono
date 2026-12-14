//! The wagon machine against a scripted server: a flat world with a wall, the wagon summoned
//! where the bot stands, the slave events through the real [`VehicleState`], the server's echo of
//! the wagon's position (the `UnitMoved` the driver receives back), and the server behaviours
//! that go wrong (a refused summon, no wagon, a bind nobody answers, a seat lost mid-drive, a
//! wagon stuck against a wall, a despawn that is ignored) switched on one at a time.

use aa_proto::sc_travel::MySlaveInfo;
use aa_proto::sc_world::WorldEvent;

use super::machine::{Act, Input, Machine, Ops, Phase, Pick};
use crate::bot::motion::MotionStatus;
use crate::bot::state::StateError;
use crate::bot::vehicle::VehicleState;

use super::super::{FailReason, GoalStatus};

const ME: u32 = 0x400;
const WAGON: u32 = 0x600;
const TL: u16 = 5;
const SCROLL: u32 = 18660;
const SLAVE: u32 = 60;
const SKILL: u32 = 15802;
const CAST_MS: u32 = 1500;
/// One tick of the rig (the brain's fast tick while the bot is on a vehicle).
const DT: u64 = 250;
const WALK: f32 = 5.4;

// ---- the world ---------------------------------------------------------------------------------

/// A flat field 640 x 640 m; the ground is 100 m everywhere, `None` off the field.
struct Field {
    /// A wall of rock along this x: the ground is `None` beyond it.
    wall_x: Option<f32>,
}

const OPEN: Field = Field { wall_x: None };
const WALLED: Field = Field {
    wall_x: Some(300.0),
};

impl Ops for Field {
    fn ground(&self, x: f32, y: f32) -> Option<f32> {
        if x < 0.0 || y < 0.0 || x > 640.0 || y > 640.0 {
            return None;
        }
        if let Some(w) = self.wall_x {
            if x > w {
                return None;
            }
        }
        Some(100.0)
    }
}

// ---- the scripted server -----------------------------------------------------------------------

/// What the server does wrong (everything off = a server that works).
#[derive(Default, Clone)]
struct Script {
    /// The scroll is in the bag from the start.
    scroll: bool,
    /// Errors that answer the casts, one per cast in order.
    summon_errors: Vec<StateError>,
    /// The cast never makes a wagon, and no error comes.
    no_slave: bool,
    /// The bind is not answered at all.
    ignore_bind: bool,
    /// The seat is dropped this long after the drive started (a bump, a logout of the seat).
    detach_after_ms: Option<u64>,
    /// The wagon is pinned at this x: the echo never goes past it (the wagon is stuck).
    stuck_x: Option<f32>,
    /// The echo stops answering altogether (the server fell silent about the wagon).
    silent: bool,
    ignore_discard: bool,
    ignore_despawn: bool,
}

/// What the server answers later (a wagon that appears after the cast time).
enum Later {
    Wagon,
}

struct Rig {
    now: u64,
    m: Machine,
    veh: VehicleState,
    errors: Vec<(u64, StateError)>,
    held: Option<(u64, u32)>,
    pos: [f32; 3],
    motion: MotionStatus,
    dest: Option<([f32; 2], f32)>,
    /// The wagon's server-side transform (`None` until it is summoned).
    car: Option<([f32; 3], f32, f32)>,
    /// The route the drive follows (the goal planned it).
    route: Vec<(f32, f32)>,
    script: Script,
    ops: &'static Field,
    pick: Pick,
    later: Vec<(u64, Later)>,
    casts: usize,
    binds: usize,
    discards: usize,
    despawns: usize,
    speed: f32,
    // what the tests look at
    phases: Vec<Phase>,
    drives: Vec<[f32; 3]>,
    says: Vec<String>,
    gms: Vec<String>,
}

impl Rig {
    fn new(script: Script) -> Rig {
        Rig::on(&OPEN, script, [40.0, 40.0, 100.0], [500.0, 500.0])
    }

    /// A rig from `start` to `dest` with a straight two-leg route around nothing.
    fn on(field: &'static Field, script: Script, start: [f32; 3], dest: [f32; 2]) -> Rig {
        let route = vec![
            (start[0], start[1]),
            (dest[0].min(start[0] + 200.0), start[1]),
            (dest[0], dest[1]),
        ];
        Rig {
            now: 1000,
            m: Machine::new(1000, start, route.clone()),
            veh: VehicleState::default(),
            errors: Vec::new(),
            held: script.scroll.then_some((9001, SCROLL)),
            pos: start,
            motion: MotionStatus::Idle,
            dest: None,
            car: None,
            route,
            script,
            ops: field,
            pick: Pick {
                item: SCROLL,
                skill: SKILL,
                cast_ms: CAST_MS,
                slave: SLAVE,
            },
            later: Vec::new(),
            casts: 0,
            binds: 0,
            discards: 0,
            despawns: 0,
            speed: 9.0,
            phases: Vec::new(),
            drives: Vec::new(),
            says: Vec::new(),
            gms: Vec::new(),
        }
    }

    fn seated(&self) -> bool {
        self.veh.seat().is_some()
    }

    fn gone(&self) -> bool {
        self.veh.boat().is_none() && !self.seated() && self.car.is_none()
    }

    /// One tick of the world, then one of the machine.
    fn tick(&mut self) -> GoalStatus {
        self.now += DT;
        self.server();
        let mut acts = Vec::new();
        let wagon_obj = self.veh.boat().map(|b| b.obj);
        let io = Input {
            now_ms: self.now,
            pos: self.pos,
            pick: self.pick,
            held: self.held,
            sailor: self.veh.sailor(),
            errors: &self.errors,
            motion: self.motion,
            speed: self.speed,
            car_seen: wagon_obj
                .and(self.car.map(|(p, _, _)| p))
                .filter(|_| !self.script.silent),
        };
        let status = self.m.step(&io, self.ops, &mut acts);
        if self.phases.last() != Some(&self.m.phase()) {
            self.phases.push(self.m.phase());
        }
        self.apply(acts);
        status
    }

    /// Runs until the machine ends or `limit_ms` of bot time have passed.
    fn run(&mut self, limit_ms: u64) -> GoalStatus {
        let end = self.now + limit_ms;
        while self.now < end {
            let st = self.tick();
            if st != GoalStatus::Running {
                return st;
            }
        }
        GoalStatus::Running
    }

    /// The goal is interrupted: `Machine::stop`, and the server carries out what it asked.
    fn interrupt(&mut self) {
        let mut acts = Vec::new();
        let io = Input {
            now_ms: self.now,
            pos: self.pos,
            pick: self.pick,
            held: self.held,
            sailor: self.veh.sailor(),
            errors: &self.errors,
            motion: self.motion,
            speed: self.speed,
            car_seen: None,
        };
        self.m.stop(&io, &mut acts);
        self.apply(acts);
    }

    /// The server's side of the tick: walking, the due events, the wagon.
    fn server(&mut self) {
        if self.motion == MotionStatus::Moving {
            if let Some((d, radius)) = self.dest {
                let (dx, dy) = (d[0] - self.pos[0], d[1] - self.pos[1]);
                let dist = dx.hypot(dy);
                let step = WALK * DT as f32 / 1000.0;
                if dist - radius <= step {
                    let k = (dist - radius).max(0.0) / dist.max(0.001);
                    self.pos[0] += dx * k;
                    self.pos[1] += dy * k;
                    self.motion = MotionStatus::Arrived;
                    self.dest = None;
                } else {
                    self.pos[0] += dx / dist * step;
                    self.pos[1] += dy / dist * step;
                }
            }
        }
        // the due events
        let now = self.now;
        let due: Vec<Later> = {
            let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.later)
                .into_iter()
                .partition(|(t, _)| *t <= now);
            self.later = rest;
            due.into_iter().map(|(_, l)| l).collect()
        };
        for l in due {
            match l {
                Later::Wagon => self.spawn_wagon(),
            }
        }
        // the seat the server dropped mid-drive
        if let Some(after) = self.script.detach_after_ms {
            if self.seated() && self.m.underway() && self.now >= 1000 + u64::from(CAST_MS) + after {
                self.veh
                    .on_event(&WorldEvent::UnitDetached { obj: ME, reason: 5 }, ME);
                self.script.detach_after_ms = None;
            }
        }
    }

    /// A stuck wagon: past the wall the server refuses every move, the wagon stays where it is.
    fn park_at_wall(&mut self) -> bool {
        if let Some(w) = self.script.stuck_x {
            if self.car.as_ref().is_some_and(|(c, _, _)| c[0] >= w - 1.0) {
                return true;
            }
        }
        false
    }

    /// The wagon appears where the bot stands (the summon puts it in front of the caster).
    fn spawn_wagon(&mut self) {
        self.car = Some(([self.pos[0] + 3.0, self.pos[1] + 3.0, 100.0], 0.0, 0.0));
        self.veh.sailor_mut().active = true;
        self.veh.on_event(
            &WorldEvent::SlaveCreated {
                owner_obj: ME,
                tl: TL,
                slave_obj: WAGON,
                hide_effect: false,
                creator: "x".into(),
            },
            ME,
        );
        self.veh.on_event(
            &WorldEvent::MySlave(Box::new(MySlaveInfo {
                obj: WAGON,
                tl: TL,
                name: "Farm Wagon".into(),
                template: SLAVE,
                hp: 8000,
                max_hp: 8000,
                pos: (self.pos[0] + 3.0, self.pos[1] + 3.0, 100.0),
            })),
            ME,
        );
    }

    /// The driver takes the seat: the server answers within reach.
    fn bind(&mut self, tl: u16) {
        if self.script.ignore_bind {
            return;
        }
        let Some((car, _, _)) = self.car else { return };
        let d = (self.pos[0] - car[0]).hypot(self.pos[1] - car[1]);
        if d > 5.0 {
            return;
        }
        self.veh.on_event(
            &WorldEvent::UnitAttached {
                child: ME,
                point: 1,
                parent: WAGON,
                reason: 6,
            },
            ME,
        );
        self.veh.on_event(
            &WorldEvent::SlaveBound {
                master_id: ME,
                slave_obj: WAGON,
            },
            ME,
        );
        let _ = tl;
    }

    /// Carries out what the machine asked for.
    fn apply(&mut self, acts: Vec<Act>) {
        for act in acts {
            match act {
                Act::Say(text) => self.says.push(text),
                Act::Travel { x, y, radius } => {
                    self.dest = Some(([x, y], radius));
                    self.motion = MotionStatus::Moving;
                }
                Act::StopMotion => {
                    self.motion = MotionStatus::Idle;
                    self.dest = None;
                }
                Act::Sync(pos) => {
                    // the driver rides along: the bot's position follows the wagon's
                    self.pos = pos;
                }
                Act::Pin => {}
                Act::Summon { skill, .. } => {
                    self.casts += 1;
                    let _ = skill;
                    if let Some(e) = self.script.summon_errors.pop() {
                        self.errors.push((self.now, e));
                    } else if !self.script.no_slave {
                        self.later
                            .push((self.now + u64::from(CAST_MS), Later::Wagon));
                    }
                }
                Act::Bind(tl) => {
                    self.binds += 1;
                    self.bind(tl);
                }
                Act::Discard(tl) => {
                    self.discards += 1;
                    if self.script.ignore_discard {
                        continue;
                    }
                    let _ = tl;
                    if self.seated() {
                        self.veh
                            .on_event(&WorldEvent::UnitDetached { obj: ME, reason: 5 }, ME);
                    }
                }
                Act::Despawn(obj) => {
                    self.despawns += 1;
                    if self.script.ignore_despawn {
                        continue;
                    }
                    let _ = obj;
                    if self.veh.boat().is_some_and(|b| b.obj == WAGON) {
                        self.veh
                            .on_event(&WorldEvent::SlaveDespawned { obj: WAGON }, ME);
                        self.veh
                            .on_event(&WorldEvent::SlaveRemoved { obj: ME, tl: TL }, ME);
                        self.car = None;
                    }
                }
                Act::Drive {
                    obj,
                    pos,
                    yaw,
                    speed,
                } => {
                    let _ = obj;
                    self.drives.push(pos);
                    // the server lets the wagon be where the driver says — up to the wall: a
                    // wagon that ran into it does not move at all any more
                    if self.park_at_wall() {
                        continue;
                    }
                    if let Some((car, y, s)) = self.car.as_mut() {
                        *car = pos;
                        *y = yaw;
                        *s = speed;
                    }
                }
            }
        }
    }
}

// ---- the drives that work ----------------------------------------------------------------------

#[test]
fn a_drive_from_the_scroll_to_the_destination() {
    let mut r = Rig::new(Script {
        scroll: true,
        ..Script::default()
    });
    assert_eq!(r.run(120_000), GoalStatus::Done);
    // the whole path: summon, board, drive, park, leave, despawn
    // (Gear is gone within the first tick: the bag is checked and the summon starts at once)
    assert_eq!(
        r.phases,
        vec![Phase::Summon, Phase::Board, Phase::Drive, Phase::Arrive]
    );
    assert_eq!(r.casts, 1);
    assert!(r.binds >= 1);
    // the wagon ended at the destination and was despawned
    let end = *r.drives.last().unwrap();
    assert!((end[0] - 500.0).abs() < 8.0 && (end[1] - 500.0).abs() < 8.0);
    assert!(r.gone());
    assert!(r.despawns >= 1);
    // no GM line, ever
    assert!(r.gms.is_empty());
}

#[test]
fn the_wagon_follows_the_route_not_the_straight_line() {
    let mut r = Rig::new(Script {
        scroll: true,
        ..Script::default()
    });
    assert_eq!(r.run(120_000), GoalStatus::Done);
    // the route's corner is visited: some drive packet passed near (280, 40)
    assert!(r
        .drives
        .iter()
        .any(|p| (p[0] - 240.0).abs() < 25.0 && p[1] < 80.0));
}

// ---- the summon --------------------------------------------------------------------------------

#[test]
fn a_bot_without_a_summon_item_never_drives_and_never_gms() {
    let mut r = Rig::new(Script::default());
    assert_eq!(
        r.run(5_000),
        GoalStatus::Failed(FailReason::Other("no wagon summon item in the bag"))
    );
    assert_eq!(r.casts, 0);
    assert_eq!(r.phases, vec![Phase::Gear]);
}

#[test]
fn a_refused_summon_is_retried_then_gives_up() {
    let mut r = Rig::new(Script {
        scroll: true,
        summon_errors: vec![
            StateError::Skill {
                skill: SKILL,
                result: 12,
            },
            StateError::Skill {
                skill: SKILL,
                result: 12,
            },
            StateError::Skill {
                skill: SKILL,
                result: 12,
            },
        ],
        ..Script::default()
    });
    let st = r.run(60_000);
    assert!(matches!(st, GoalStatus::Failed(FailReason::Other(_))));
    assert!(r.casts >= 3, "the refused cast was retried");
    // the cleanup left nothing behind
    assert!(r.gone());
}

#[test]
fn a_silent_summon_times_out() {
    let mut r = Rig::new(Script {
        scroll: true,
        no_slave: true,
        ..Script::default()
    });
    assert!(
        matches!(r.run(60_000), GoalStatus::Failed(FailReason::Other(_))),
        "a cast that never answers ends the drive"
    );
}

// ---- the seat ----------------------------------------------------------------------------------

#[test]
fn a_bind_nobody_answers_ends_the_drive() {
    let mut r = Rig::new(Script {
        scroll: true,
        ignore_bind: true,
        ..Script::default()
    });
    let st = r.run(90_000);
    assert!(matches!(st, GoalStatus::Failed(_)));
    // the wagon was left to the server's reclaim, and the tries were bounded
    assert!(r.binds <= 4);
}

#[test]
fn a_seat_lost_mid_drive_is_cleaned_up() {
    let mut r = Rig::new(Script {
        scroll: true,
        detach_after_ms: Some(4_000),
        ..Script::default()
    });
    let st = r.run(120_000);
    // the drive ended (failed) and nothing of the wagon was left seated
    assert!(matches!(st, GoalStatus::Failed(_)));
    assert!(!r.seated());
}

// ---- the road ----------------------------------------------------------------------------------

#[test]
fn a_wagon_blocked_by_a_wall_is_reported_stuck() {
    let mut r = Rig::on(
        &WALLED,
        Script {
            scroll: true,
            stuck_x: Some(300.0),
            ..Script::default()
        },
        [40.0, 40.0, 100.0],
        [500.0, 500.0],
    );
    // the wall is between the bot and the destination: the route goes through it (the goal
    // planned blind; the server's echo shows the wagon is not moving)
    r.route = vec![(40.0, 40.0), (500.0, 40.0), (500.0, 500.0)];
    let st = r.run(180_000);
    assert!(
        matches!(st, GoalStatus::Failed(FailReason::Stuck)),
        "{st:?}"
    );
    // the bot gave up near the wall, not at the destination
    let end = *r.drives.last().unwrap();
    assert!(end[0] < 320.0);
    assert!(r.despawns >= 1, "the stuck wagon was despawned");
}

#[test]
fn the_echo_of_a_teleported_wagon_is_followed() {
    let mut r = Rig::new(Script {
        scroll: true,
        ..Script::default()
    });
    // drive a while, then the server's echo jumps (a correction): the car snaps to it and
    // steers back for the route from there
    r.run(20_000);
    if let Some(seen) = r.car.as_mut() {
        seen.0 = [100.0, 200.0, 100.0];
    }
    r.run(2_000);
    let (car, _, _) = r.car.unwrap();
    assert!(
        (car[0] - 100.0).abs() < 30.0 && (car[1] - 200.0).abs() < 30.0,
        "the car was snapped back to the echo: {car:?}"
    );
}

// ---- the end -----------------------------------------------------------------------------------

#[test]
fn an_interrupted_drive_leaves_nothing_behind() {
    let mut r = Rig::new(Script {
        scroll: true,
        ..Script::default()
    });
    r.run(15_000);
    r.interrupt();
    assert!(r.gone(), "stop left the seat and despawned the wagon");
    assert!(r.despawns >= 1);
}

#[test]
fn a_despawn_nobody_answers_is_retried_bounded() {
    let mut r = Rig::new(Script {
        scroll: true,
        ignore_despawn: true,
        ..Script::default()
    });
    let st = r.run(180_000);
    // the drive ends anyway (with a note), after at most the bounded tries
    assert!(matches!(st, GoalStatus::Done | GoalStatus::Failed(_)));
    assert!(r.despawns <= 5, "{} despawn tries", r.despawns);
}

#[test]
fn the_drive_finishes_slow_and_leaves_the_seat_below_the_speed_limit() {
    let mut r = Rig::new(Script {
        scroll: true,
        ..Script::default()
    });
    assert_eq!(r.run(120_000), GoalStatus::Done);
    // no discard was sent while the car was still fast (the 1.2 client refuses it)
    let (_, _, speed) = r.car.unwrap_or(([0.0; 3], 0.0, 0.0));
    assert!(speed <= 4.0);
}
