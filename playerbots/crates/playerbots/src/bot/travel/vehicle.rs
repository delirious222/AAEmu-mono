//! Which vehicle a trip takes, and which boat a purpose wants.
//!
//! Pure functions over numbers, like [`super::plan`]: the trip (distance, over sea, cargo) and
//! the bot's options (the features that are on, the speeds) go in, the vehicle comes out. The
//! goal drives the choice, not a fixed slot: a naval patrol wants an armed cutter, a sea trade
//! run the merchant schooner, a fishing trip the junk, a solo exploration the fast clipper; on
//! land a carried pack takes the wagon when one is available, a plain trip the mount, a short
//! hop is walked. The vehicles themselves stay where they are: the boat is the sail goal, the
//! mount the mount duty, the wagon the wagon goal ([`crate::bot::goals::wagon`]).

use aa_world::travel::ShipFamily;

/// Land trips shorter than this are walked even with a wagon available (the summon, the boarding
/// and the despawn cost more than they save).
pub const WAGON_OVER_M: f32 = 300.0;
/// Land cargo trips longer than this outlast a wagon's usefulness (the feed, the despawn walk):
/// the mount or a portal takes over.
pub const WAGON_UNDER_M: f32 = 2_500.0;
/// Speed assumed for a wagon on a road, in m/s (the driver's own packets decide; the server's
/// move guard allows far more).
pub const WAGON_MPS: f32 = 9.0;
/// Speed assumed for the mount ([`crate::config::MountsCfg::speed`]'s default).
pub const MOUNT_MPS: f32 = 10.0;
/// Speed assumed for a boat at sea (the slow rowboat; the sail goal plans with the real hull).
pub const BOAT_MPS: f32 = 3.0;
/// Run speed assumed for the walk ([`super::plan::RUN_MPS`]).
pub const RUN_MPS: f32 = 5.4;

/// What the trip is for: the goal's answer to "why are we going".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Carry a trade pack (or other cargo).
    Cargo,
    /// Fight at sea (a naval patrol, a raid).
    NavalCombat,
    /// Catch and sell fish.
    Fishing,
    /// See new places.
    Explore,
    /// An errand: a quest step, a delivery, a walk between towns.
    Errand,
}

/// The vehicle a trip takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vehicle {
    /// Walk (or use the portal feature, which plans on top of walking).
    Walk,
    /// Summon the mount ([`crate::bot::mount`]).
    Mount,
    /// Summon a wagon and drive ([`crate::bot::goals::wagon`]).
    Wagon,
    /// Summon a boat and sail ([`crate::bot::goals::sail`]).
    Boat,
}

/// The bot's vehicle options, gathered from the config and the world.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// `[behavior] sailing`: a boat may be summoned.
    pub sailing: bool,
    /// `[mounts] enabled` and `[mounts] mounts`: the mount may be summoned.
    pub mounts: bool,
    /// `[behavior] land_vehicles`: a wagon may be summoned and driven.
    pub land_vehicles: bool,
    /// The shortest trip the mount is summoned for (metres, `[mounts] summon_over_m`).
    pub mount_summon_over_m: f32,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            sailing: true,
            mounts: true,
            land_vehicles: false,
            mount_summon_over_m: 250.0,
        }
    }
}

/// One trip to decide about.
#[derive(Debug, Clone, Copy)]
pub struct Trip {
    /// Straight-line distance, in metres.
    pub metres: f32,
    /// The trip crosses the sea (another continent's waters).
    pub over_sea: bool,
    /// The bot carries cargo (a trade pack).
    pub laden: bool,
    /// What the trip is for.
    pub purpose: Purpose,
}

impl Trip {
    /// A plain errand on foot over `metres`.
    pub fn errand(metres: f32) -> Trip {
        Trip {
            metres,
            over_sea: false,
            laden: false,
            purpose: Purpose::Errand,
        }
    }
}

/// The vehicle for `trip`: the sea goes by boat, cargo on land by wagon when the feature is on
/// and the trip is in the wagon's range, a plain trip by mount when it is long enough, the rest
/// on foot. A trip that is not finite is walked (the caller miscounted; walking cannot fail).
pub fn choose(trip: &Trip, p: &Policy) -> Vehicle {
    if !trip.metres.is_finite() {
        return Vehicle::Walk;
    }
    if trip.over_sea {
        return if p.sailing {
            Vehicle::Boat
        } else {
            Vehicle::Walk
        };
    }
    if p.land_vehicles && trip.laden && (WAGON_OVER_M..=WAGON_UNDER_M).contains(&trip.metres) {
        return Vehicle::Wagon;
    }
    if p.mounts && trip.metres >= p.mount_summon_over_m {
        return Vehicle::Mount;
    }
    Vehicle::Walk
}

/// The boat families `purpose` wants, best first. The sail goal takes the first one it can get a
/// scroll of (the fixed `[sail] ship` always wins over this).
pub fn sea_families(purpose: Purpose) -> &'static [ShipFamily] {
    match purpose {
        // The cutter is armed (8 cannons); the schooner has 2 and a lot of hull.
        Purpose::NavalCombat => &[ShipFamily::Cutter, ShipFamily::Schooner, ShipFamily::Yawl],
        // The merchant schooner carries 20 packs, the junk 4 racks and a hold.
        Purpose::Cargo => &[ShipFamily::Schooner, ShipFamily::Junk, ShipFamily::Cutter],
        // The junk is the fisher's work boat, the clipper its fast variant.
        Purpose::Fishing => &[ShipFamily::Junk, ShipFamily::Clipper],
        // The clipper is the fastest hull; the rowboat is what a new sailor gets.
        Purpose::Explore => &[ShipFamily::Clipper, ShipFamily::Rowboat],
        // Cheap and small.
        Purpose::Errand => &[ShipFamily::Rowboat, ShipFamily::Clipper],
    }
}

/// Seconds a trip of `metres` takes with `vehicle` (rough, for route scores).
pub fn secs(metres: f32, vehicle: Vehicle) -> f32 {
    let speed = match vehicle {
        Vehicle::Walk => RUN_MPS,
        Vehicle::Mount => MOUNT_MPS,
        Vehicle::Wagon => WAGON_MPS,
        Vehicle::Boat => BOAT_MPS,
    };
    metres / speed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trip(metres: f32, over_sea: bool, laden: bool, purpose: Purpose) -> Trip {
        Trip {
            metres,
            over_sea,
            laden,
            purpose,
        }
    }

    #[test]
    fn the_sea_goes_by_boat_and_only_with_sailing_on() {
        assert_eq!(
            choose(
                &trip(3_000.0, true, false, Purpose::Explore),
                &Policy::default()
            ),
            Vehicle::Boat
        );
        // cargo or combat, the sea is the boat's
        assert_eq!(
            choose(
                &trip(3_000.0, true, true, Purpose::Cargo),
                &Policy::default()
            ),
            Vehicle::Boat
        );
        let p = Policy {
            sailing: false,
            ..Policy::default()
        };
        assert_eq!(
            choose(&trip(3_000.0, true, false, Purpose::Explore), &p),
            Vehicle::Walk
        );
    }

    #[test]
    fn cargo_on_land_takes_the_wagon_within_its_range() {
        let p = Policy {
            land_vehicles: true,
            ..Policy::default()
        };
        // 300 m to 2.5 km with a pack: the wagon
        assert_eq!(
            choose(&trip(300.0, false, true, Purpose::Cargo), &p),
            Vehicle::Wagon
        );
        assert_eq!(
            choose(&trip(2_500.0, false, true, Purpose::Cargo), &p),
            Vehicle::Wagon
        );
        // too short for the wagon: the mount takes the gap (or the feet, without one)
        assert_eq!(
            choose(&trip(299.0, false, true, Purpose::Cargo), &p),
            Vehicle::Mount
        );
        let mut no_mount = p;
        no_mount.mounts = false;
        assert_eq!(
            choose(&trip(299.0, false, true, Purpose::Cargo), &no_mount),
            Vehicle::Walk
        );
        assert_eq!(
            choose(&trip(2_501.0, false, true, Purpose::Cargo), &p),
            Vehicle::Mount
        );
        // without the feature: the mount covers the long trips, the walk the short ones
        assert_eq!(
            choose(
                &trip(1_000.0, false, true, Purpose::Cargo),
                &Policy::default()
            ),
            Vehicle::Mount
        );
        // unladen, the wagon stays in the shed even in range
        assert_eq!(
            choose(&trip(1_000.0, false, false, Purpose::Cargo), &p),
            Vehicle::Mount
        );
        // not a number: walk
        assert_eq!(
            choose(&trip(f32::NAN, false, true, Purpose::Cargo), &p),
            Vehicle::Walk
        );
    }

    #[test]
    fn plain_trips_take_the_mount_and_short_ones_the_feet() {
        let p = Policy::default();
        assert_eq!(
            choose(&trip(2_000.0, false, false, Purpose::Errand), &p),
            Vehicle::Mount
        );
        assert_eq!(
            choose(&trip(100.0, false, false, Purpose::Errand), &p),
            Vehicle::Walk
        );
        // an exploration of a kilometre does not summon the wagon even for its purpose
        let p = Policy {
            land_vehicles: true,
            ..Policy::default()
        };
        assert_eq!(
            choose(&trip(1_000.0, false, false, Purpose::Explore), &p),
            Vehicle::Mount
        );
    }

    #[test]
    fn the_mount_distance_follows_the_policy() {
        let p = Policy {
            mounts: false,
            ..Policy::default()
        };
        assert_eq!(
            choose(&trip(2_000.0, false, false, Purpose::Errand), &p),
            Vehicle::Walk
        );
        let p = Policy {
            mount_summon_over_m: 3_000.0,
            ..Policy::default()
        };
        assert_eq!(
            choose(&trip(2_000.0, false, false, Purpose::Errand), &p),
            Vehicle::Walk
        );
        assert_eq!(
            choose(&trip(3_000.0, false, false, Purpose::Errand), &p),
            Vehicle::Mount
        );
    }

    #[test]
    fn purposes_pick_their_boats() {
        assert_eq!(
            sea_families(Purpose::NavalCombat)[0],
            ShipFamily::Cutter,
            "the armed hull fights"
        );
        assert_eq!(sea_families(Purpose::Cargo)[0], ShipFamily::Schooner);
        assert_eq!(sea_families(Purpose::Fishing)[0], ShipFamily::Junk);
        assert_eq!(sea_families(Purpose::Explore)[0], ShipFamily::Clipper);
        assert_eq!(sea_families(Purpose::Errand)[0], ShipFamily::Rowboat);
    }

    #[test]
    fn the_cost_model_ranks_the_fast_hulls_first() {
        assert!(secs(1_000.0, Vehicle::Mount) < secs(1_000.0, Vehicle::Walk));
        assert!(secs(1_000.0, Vehicle::Wagon) < secs(1_000.0, Vehicle::Walk));
        assert!(secs(1_000.0, Vehicle::Boat) > secs(1_000.0, Vehicle::Walk));
    }
}
