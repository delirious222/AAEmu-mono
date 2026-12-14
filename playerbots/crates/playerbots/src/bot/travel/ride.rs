//! Riding with somebody: a bot boards another bot's vehicle as a passenger and rides along.
//!
//! The coordinator matches a driving bot's ride offer to a walking bot's request (see
//! [`super::super::coordinator`]); the walker gets a `BotCmd::Ride` and keeps its [`Ride`] here.
//! The duty (called from the brain next to the portal duty) walks the bot to the vehicle, casts
//! the passenger-seat skill on it and, once seated, rides until the vehicle is near the
//! destination — then leaves the seat and walks the last bit. Every way out falls back to
//! walking: the boarding refused, the seat never granted, the vehicle that never moves, the
//! timeout. While the duty is busy it returns `true` and the goal waits (the same hold the
//! portal duty uses).
//!
//! The walking bot also asks for a lift here: a long trip on foot ([`HITCH_OVER_M`]) sends a
//! hitch request to the coordinator every so often, so a driver headed the same way can pick the
//! bot up. A bot that carries a pack never hitches (its trade run owns the route) and never
//! answers an offer (the command handler drops it).

use aa_proto::cs;

use crate::bot::coordinator;
use crate::bot::ctx::Ctx;
use crate::bot::motion::Pace;
use aa_world::travel::boat::{PASSENGER_FIRST, PASSENGER_LAST};

/// The whole ride takes at most this long (bot clock); past it the bot walks.
pub const RIDE_MS: u64 = 6 * 60_000;
/// The boarding is retried this often while within reach of the vehicle.
const TAKE_EVERY_MS: u64 = 2_500;
/// At most this many boarding casts before the bot walks.
const MAX_TAKES: u8 = 4;
/// The vehicle is boarded within this distance (the server's reach for the seat skill).
const BOARD_REACH_M: f32 = 3.0;
/// The bot walks to the vehicle within this radius before casting.
const WALK_REACH_M: f32 = 2.0;
/// The ride ends this close to the destination (the bot walks the last bit).
const ARRIVE_M: f32 = 15.0;
/// A walking bot with a longer trip than this asks for a lift (metres).
pub const HITCH_OVER_M: f32 = 600.0;
/// A hitch request is sent this often while the long walk goes on.
const HITCH_EVERY_MS: u64 = 12_000;

/// A lift the coordinator offered: the driver's vehicle and where the ride goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ride {
    /// The vehicle's object id.
    pub vehicle: u32,
    /// The driver (the vehicle's owner).
    pub driver: u32,
    /// Where the vehicle is now.
    pub at: [f32; 2],
    /// Where the ride ends.
    pub dest: [f32; 2],
    /// The bot clock the ride was offered at.
    pub since_ms: u64,
    /// Bot clock of the last boarding cast (0 = none yet).
    sent_ms: u64,
    /// Boarding casts so far.
    takes: u8,
}

impl Ride {
    /// A ride offered now.
    pub fn new(vehicle: u32, driver: u32, at: [f32; 2], dest: [f32; 2], now_ms: u64) -> Ride {
        Ride {
            vehicle,
            driver,
            at,
            dest,
            since_ms: now_ms,
            sent_ms: 0,
            takes: 0,
        }
    }
}

/// What the bot knows this tick.
struct Io {
    now_ms: u64,
    pos: [f32; 3],
    /// Where the vehicle is (`None` when it is out of view).
    vehicle: Option<[f32; 3]>,
    /// The seat the bot occupies (`None` when it is not seated), with the vehicle and the point.
    seat: Option<(u32, u8)>,
}

/// What the duty should do.
#[derive(Debug, Clone, PartialEq)]
enum Act {
    /// Walk to the vehicle.
    Walk([f32; 2]),
    /// Cast the passenger-seat skill on the vehicle.
    Take(u32),
    /// Leave the seat.
    Leave,
    /// Stay seated and enjoy the view.
    Stay,
    /// The ride is over (boarded or given up): the state is dropped by the duty.
    Done,
}

/// One step of the ride. Pure: an [`Io`] in, an [`Act`] out.
fn step(ride: &mut Ride, io: &Io) -> Act {
    if io.now_ms.saturating_sub(ride.since_ms) > RIDE_MS {
        // Past the timeout: leave the seat if seated, walk either way.
        return if io.seat.is_some() {
            Act::Leave
        } else {
            Act::Done
        };
    }
    // Seated: the ride is on. Off near the destination (the vehicle's position, or the bot's —
    // while seated they move together).
    if let Some((parent, point)) = io.seat {
        if parent == ride.vehicle && (PASSENGER_FIRST..=PASSENGER_LAST).contains(&point) {
            let at = io.vehicle.map_or([io.pos[0], io.pos[1]], |v| [v[0], v[1]]);
            let to_dest = (at[0] - ride.dest[0]).hypot(at[1] - ride.dest[1]);
            return if to_dest <= ARRIVE_M {
                Act::Leave
            } else {
                Act::Stay
            };
        }
    }
    let Some(v) = io.vehicle else {
        // The vehicle is out of view: walk to where it was last seen (the offer's position).
        return Act::Walk(ride.at);
    };
    let d = (io.pos[0] - v[0]).hypot(io.pos[1] - v[1]);
    if d <= BOARD_REACH_M {
        if ride.sent_ms != 0 && io.now_ms.saturating_sub(ride.sent_ms) < TAKE_EVERY_MS {
            return Act::Stay;
        }
        ride.takes += 1;
        ride.sent_ms = io.now_ms.max(1);
        return if ride.takes > MAX_TAKES {
            Act::Done
        } else {
            Act::Take(ride.vehicle)
        };
    }
    Act::Walk([v[0], v[1]])
}

/// One brain tick of the ride duty: carries the ride out, and asks for a lift on long walks.
/// `true` while the bot is busy riding (the goal waits, like during a portal cast).
pub fn duty(ctx: &mut Ctx<'_>) -> bool {
    if ctx.state.me.dead || !ctx.state.me.spawned {
        return false;
    }
    // The hitch: a long walk with no vehicle of one's own asks the coordinator for a lift.
    hitch(ctx);
    let Some(mut ride) = ctx.state.ride else {
        return false;
    };
    let io = Io {
        now_ms: ctx.now_ms,
        pos: ctx.state.me.pos,
        vehicle: ctx.state.units.get(&ride.vehicle).map(|u| u.pos),
        seat: ctx.state.vehicle.seat().map(|s| (s.parent, s.point)),
    };
    let act = step(&mut ride, &io);
    let busy = match act {
        Act::Walk(at) => {
            ctx.travel(at[0], at[1], WALK_REACH_M, Pace::Run);
            true
        }
        Act::Take(obj) => {
            ctx.send(cs::take_passenger_seat(ctx.state.me.obj, obj));
            true
        }
        Act::Stay => true,
        Act::Leave => {
            if let Some(s) = ctx.state.vehicle.sailor().and_then(|s| {
                s.boat
                    .as_ref()
                    .filter(|b| b.obj == ride.vehicle)
                    .map(|b| b.tl)
            }) {
                ctx.send(cs::discard_slave(s));
            }
            ctx.state.ride = None;
            ctx.log.say("ride: arrived, walking the last bit");
            false
        }
        Act::Done => {
            ctx.state.ride = None;
            ctx.log.say("ride: gave up, walking");
            false
        }
    };
    if busy {
        ctx.state.ride = Some(ride);
    }
    busy
}

/// A long walk asks the coordinator for a lift (a driver headed the same way may answer).
fn hitch(ctx: &mut Ctx<'_>) {
    if !ctx.cfg.behavior.land_vehicles && !ctx.cfg.behavior.sailing {
        return;
    }
    // A pack carrier's route is its own; a seated bot is already riding; a driver is offering.
    if ctx.state.ride.is_some()
        || ctx.state.vehicle.sailor().is_some_and(|s| s.boat.is_some())
        || super::super::goals::trade_run::carried_pack_in(ctx.world, &ctx.state.equipment)
            .is_some()
    {
        return;
    }
    let Some(dest) = ctx.motion.destination() else {
        return;
    };
    let at = [ctx.state.me.pos[0], ctx.state.me.pos[1]];
    let metres = (dest.0 - at[0]).hypot(dest.1 - at[1]);
    if metres < HITCH_OVER_M {
        return;
    }
    if ctx.now_ms.saturating_sub(ctx.state.hitch_sent_ms) < HITCH_EVERY_MS {
        return;
    }
    ctx.state.hitch_sent_ms = ctx.now_ms;
    ctx.coord.request_ride(coordinator::HitchRequest {
        bot: ctx.state.me.obj,
        at,
        dest: [dest.0, dest.1],
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn io(now_ms: u64, pos: [f32; 3], vehicle: Option<[f32; 3]>, seat: Option<(u32, u8)>) -> Io {
        Io {
            now_ms,
            pos,
            vehicle,
            seat,
        }
    }

    fn ride() -> Ride {
        Ride::new(0x600, 0x200, [100.0, 100.0], [500.0, 500.0], 1_000)
    }

    #[test]
    fn a_ride_walks_to_the_vehicle_takes_a_seat_and_rides() {
        let mut r = ride();
        // the vehicle is out of view: walk to where the offer said it is
        assert_eq!(
            step(&mut r, &io(1_250, [80.0, 80.0, 10.0], None, None)),
            Act::Walk([100.0, 100.0])
        );
        // in view but far: walk to it
        assert_eq!(
            step(
                &mut r,
                &io(1_250, [80.0, 80.0, 10.0], Some([100.0, 100.0, 10.0]), None)
            ),
            Act::Walk([100.0, 100.0])
        );
        // within reach: cast
        assert_eq!(
            step(
                &mut r,
                &io(
                    1_250,
                    [101.0, 101.0, 10.0],
                    Some([100.0, 100.0, 10.0]),
                    None
                )
            ),
            Act::Take(0x600)
        );
        // seated at a passenger point: stay
        assert_eq!(
            step(
                &mut r,
                &io(
                    1_500,
                    [100.0, 100.0, 10.0],
                    Some([105.0, 105.0, 10.0]),
                    Some((0x600, 2))
                )
            ),
            Act::Stay
        );
    }

    #[test]
    fn the_seat_is_left_near_the_destination() {
        let mut r = ride();
        assert_eq!(
            step(
                &mut r,
                &io(
                    60_000,
                    [490.0, 490.0, 10.0],
                    Some([495.0, 495.0, 10.0]),
                    Some((0x600, 2))
                )
            ),
            Act::Leave
        );
        // far from it: keep riding
        assert_eq!(
            step(
                &mut r,
                &io(
                    60_000,
                    [200.0, 200.0, 10.0],
                    Some([205.0, 205.0, 10.0]),
                    Some((0x600, 2))
                )
            ),
            Act::Stay
        );
        // the driver's own seat never counts (a passenger bot does not take point 1); in
        // reach, the bot casts again for a free passenger seat
        assert_eq!(
            step(
                &mut r,
                &io(
                    60_000,
                    [497.0, 497.0, 10.0],
                    Some([495.0, 495.0, 10.0]),
                    Some((0x600, 1))
                )
            ),
            Act::Take(0x600)
        );
    }

    #[test]
    fn a_boarding_nobody_answers_gives_up_bounded() {
        let mut r = ride();
        let mut act = Act::Stay;
        for i in 0..8 {
            act = step(
                &mut r,
                &io(
                    1_250 + i * TAKE_EVERY_MS,
                    [101.0, 101.0, 10.0],
                    Some([100.0, 100.0, 10.0]),
                    None,
                ),
            );
        }
        assert_eq!(act, Act::Done, "past the bounded tries the bot walks");
        assert!(r.takes > MAX_TAKES);
    }

    #[test]
    fn the_ride_times_out() {
        let mut r = ride();
        assert_eq!(
            step(
                &mut r,
                &io(1_000 + RIDE_MS + 1, [80.0, 80.0, 10.0], None, None)
            ),
            Act::Done
        );
        // seated when the timeout hits: the seat is left first
        let mut r = ride();
        assert_eq!(
            step(
                &mut r,
                &io(
                    1_000 + RIDE_MS + 1,
                    [80.0, 80.0, 10.0],
                    None,
                    Some((0x600, 2))
                )
            ),
            Act::Leave
        );
    }
}
