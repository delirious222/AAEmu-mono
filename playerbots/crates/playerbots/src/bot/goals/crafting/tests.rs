//! Tests of the crafting machine: synthetic surroundings, no server.

use super::*;
use crate::bot::goals::GoalStatus::Failed;

/// A one-material job: two iron ore (item 100) make one iron ingot (item 200), target 1.
fn job() -> Job {
    Job {
        craft: Craft {
            id: 5000,
            name: "Iron Ingot".into(),
            skill_id: 0,
            labor: 5,
            product: (200, 1),
            materials: Box::new([(100, 2)]),
            is_pack: false,
            req_doodad: 0,
            benches: Box::new([900]),
            req_level: 0,
            actability_group: 0,
            actability_limit: 0,
        },
        target: 1,
        buy: true,
        gather: true,
        max_spend_pct: 50,
    }
}

/// A bag: how many of each item it holds.
fn bag(held: &[(u32, i64)]) -> impl Fn(u32) -> i64 + '_ {
    move |item| held.iter().find(|(i, _)| *i == item).map_or(0, |(_, n)| *n)
}

/// A merchant that sells the material in reach, 5 copper a piece.
fn merchant() -> Source {
    Source {
        item: 100,
        merchant: Some((7, [10.0, 10.0, 0.0], 70, 5)),
        ..Source::default()
    }
}

/// A gather doodad in reach that yields the material (use skill 8000).
fn gather() -> Source {
    Source {
        item: 100,
        gather: Some((8, [12.0, 10.0, 0.0], 80, 8000)),
        ..Source::default()
    }
}

/// The input for one tick: `now`, bag closure, sources, bench, refusals.
#[allow(clippy::too_many_arguments)]
fn io<'a>(
    now_ms: u64,
    held: &'a dyn Fn(u32) -> i64,
    sources: &'a [Source],
    bench: Option<(u32, [f32; 3])>,
    product_held: i64,
    refused: Option<(i16, u32)>,
) -> Input<'a> {
    Input {
        now_ms,
        pos: [10.0, 10.0, 0.0],
        product_held,
        money: 10_000,
        held,
        sources,
        bench,
        bench_spawn: None,
        refused,
    }
}

#[test]
fn the_job_buys_casts_and_finishes() {
    let mut m = Machine::new(job(), 1_000);
    // tick 1: the bag is empty; the machine buys both ore in one order
    let (acts, status) = m.step(&io(1_000, &bag(&[]), &[merchant()], None, 0, None));
    assert_eq!(status, GoalStatus::Running);
    assert_eq!(
        acts,
        vec![Act::Buy {
            npc: 7,
            item: 100,
            count: 2
        }]
    );
    // tick 2: the buy is still waited for (nothing comes back from one that worked)
    let (acts, _) = m.step(&io(3_000, &bag(&[]), &[merchant()], None, 0, None));
    assert!(acts.is_empty(), "the buy waits {acts:?}");
    // tick 3: past the wait with a quiet bag, the order is retried
    let (acts, _) = m.step(&io(
        1_000 + WAIT_MS + 1,
        &bag(&[]),
        &[merchant()],
        None,
        0,
        None,
    ));
    assert_eq!(
        acts,
        vec![Act::Buy {
            npc: 7,
            item: 100,
            count: 2
        }]
    );
    // tick 4: the ore is in the bag; the machine heads for the bench (in view, in reach)
    let (acts, _) = m.step(&io(
        20_000,
        &bag(&[(100, 2)]),
        &[merchant()],
        Some((9, [10.0, 10.0, 0.0])),
        0,
        None,
    ));
    assert_eq!(
        acts,
        vec![
            Act::StopMotion,
            Act::Face { x: 10.0, y: 10.0 },
            Act::Craft {
                craft: 5000,
                bench: 9
            }
        ]
    );
    // tick 5: the cast is waited for
    let (acts, _) = m.step(&io(
        21_000,
        &bag(&[(100, 2)]),
        &[merchant()],
        Some((9, [10.0, 10.0, 0.0])),
        0,
        None,
    ));
    assert!(acts.is_empty(), "the cast waits {acts:?}");
    // tick 6: the product is in the bag; the job is done
    let (acts, status) = m.step(&io(25_000, &bag(&[(100, 0), (200, 1)]), &[], None, 1, None));
    assert_eq!(status, GoalStatus::Done, "{acts:?}");
    assert!(
        acts.iter()
            .any(|a| matches!(a, Act::Say(t) if t.contains("holds 1"))),
        "{acts:?}"
    );
}

#[test]
fn a_too_costly_material_is_gathered_instead() {
    let mut m = Machine::new(job(), 1_000);
    // 2 ore at 300 copper = 600, the budget is half of 1 000 = 500 -> too dear.
    let dear = Source {
        item: 100,
        merchant: Some((7, [10.0, 10.0, 0.0], 70, 300)),
        ..Source::default()
    };
    let (acts, _) = m.step(&Input {
        now_ms: 1_000,
        pos: [10.0, 10.0, 0.0],
        product_held: 0,
        money: 1_000,
        held: &bag(&[]),
        sources: &[dear, gather()],
        bench: None,
        bench_spawn: None,
        refused: None,
    });
    assert!(
        acts.iter()
            .any(|a| matches!(a, Act::Say(t) if t.contains("gathering instead"))),
        "{acts:?}"
    );
    // the next tick gathers instead of buying
    let (acts, _) = m.step(&io(1_100, &bag(&[]), &[dear, gather()], None, 0, None));
    assert_eq!(
        acts,
        vec![
            Act::StopMotion,
            Act::Face { x: 12.0, y: 10.0 },
            Act::Gather {
                skill: 8000,
                doodad: 8
            }
        ]
    );
}

#[test]
fn nothing_in_view_sends_the_bot_to_the_nearest_spawn() {
    let mut m = Machine::new(job(), 1_000);
    let far = Source {
        item: 100,
        merchant_spawn: Some([500.0, 500.0]),
        gather_spawn: Some([900.0, 900.0]),
        ..Source::default()
    };
    let (acts, _) = m.step(&io(1_000, &bag(&[]), &[far], None, 0, None));
    assert_eq!(
        acts,
        vec![Act::Travel { x: 500.0, y: 500.0 }],
        "the merchant is the first way"
    );
    // no merchant at all, only a gather spot: the bot walks there
    let only_gather = Source {
        item: 100,
        gather_spawn: Some([900.0, 900.0]),
        ..Source::default()
    };
    let (acts, _) = m.step(&io(1_000, &bag(&[]), &[only_gather], None, 0, None));
    assert_eq!(acts, vec![Act::Travel { x: 900.0, y: 900.0 }]);
}

#[test]
fn a_refused_buy_falls_back_to_gathering() {
    let mut m = Machine::new(job(), 1_000);
    let (acts, _) = m.step(&io(
        1_000,
        &bag(&[]),
        &[merchant(), gather()],
        None,
        0,
        None,
    ));
    assert!(matches!(acts.first(), Some(Act::Buy { .. })), "{acts:?}");
    // the buy is refused during the wait
    let (acts, _) = m.step(&io(
        2_000,
        &bag(&[]),
        &[merchant(), gather()],
        None,
        0,
        Some((3, 0)),
    ));
    assert!(
        acts.iter()
            .any(|a| matches!(a, Act::Say(t) if t.contains("refused"))),
        "{acts:?}"
    );
    // the next tick gathers
    let (acts, _) = m.step(&io(
        2_100,
        &bag(&[]),
        &[merchant(), gather()],
        None,
        0,
        None,
    ));
    assert!(matches!(acts.last(), Some(Act::Gather { .. })), "{acts:?}");
}

#[test]
fn no_way_to_get_the_material_fails() {
    let mut m = Machine::new(job(), 1_000);
    let (_, status) = m.step(&io(1_000, &bag(&[]), &[Source::default()], None, 0, None));
    assert_eq!(
        status,
        Failed(FailReason::Other("")),
        "no merchant and no gather spot is the end"
    );
}

#[test]
fn a_silent_cast_is_retried_and_bounded() {
    let mut m = Machine::new(job(), 1_000);
    let bench = Some((9, [10.0, 10.0, 0.0]));
    m.step(&io(1_000, &bag(&[(100, 2)]), &[merchant()], bench, 0, None));
    // the cast went out; a silent wait retries after WAIT_MS
    let (acts, _) = m.step(&io(
        1_000 + WAIT_MS + 1,
        &bag(&[(100, 2)]),
        &[],
        bench,
        0,
        None,
    ));
    assert!(
        acts.iter()
            .any(|a| matches!(a, Act::Say(t) if t.contains("silent"))),
        "{acts:?}"
    );
    let (acts, _) = m.step(&io(
        1_000 + WAIT_MS + 2,
        &bag(&[(100, 2)]),
        &[],
        bench,
        0,
        None,
    ));
    assert!(matches!(acts.last(), Some(Act::Craft { .. })), "{acts:?}");
    // MAX_CASTS casts and still nothing: the job fails
    let mut status = GoalStatus::Running;
    for i in 0..8u64 {
        let (_, s) = m.step(&io(
            2_000 + i * (WAIT_MS + 2),
            &bag(&[(100, 2)]),
            &[],
            bench,
            0,
            None,
        ));
        status = s;
        if s != GoalStatus::Running {
            break;
        }
    }
    assert_eq!(
        status,
        Failed(FailReason::Other("")),
        "the casts are bounded"
    );
}

#[test]
fn a_refused_craft_goes_back_to_the_bench() {
    let mut m = Machine::new(job(), 1_000);
    let bench = Some((9, [10.0, 10.0, 0.0]));
    m.step(&io(1_000, &bag(&[(100, 2)]), &[merchant()], bench, 0, None));
    // (the craft is answered with an error: the materials were spent, say)
    let (_, status) = m.step(&io(1_500, &bag(&[(100, 0)]), &[], bench, 0, Some((9, 0))));
    assert_eq!(status, GoalStatus::Running, "a refusal is one retry");
    let (acts, _) = m.step(&io(1_600, &bag(&[(100, 0)]), &[merchant()], bench, 0, None));
    // the ore is gone: the machine is back in the supply phase, buying again
    assert!(matches!(acts.first(), Some(Act::Buy { .. })), "{acts:?}");
}

#[test]
fn the_whole_job_times_out() {
    let mut m = Machine::new(job(), 1_000);
    let (_, status) = m.step(&io(
        1_000 + TOTAL_MS + 1,
        &bag(&[]),
        &[merchant()],
        None,
        0,
        None,
    ));
    assert_eq!(status, Failed(FailReason::Timeout));
}

#[test]
fn the_price_guard_never_overspends() {
    // a poor bot: 100 copper, budget 50; one ore is 5, two are 10 -> affordable
    let mut m = Machine::new(job(), 1_000);
    let (_, status) = m.step(&io(1_000, &bag(&[]), &[merchant()], None, 0, None));
    assert_eq!(status, GoalStatus::Running);
    // with 8 copper the two ore (10) cost more than half of it (4): gather instead
    let mut poor = Machine::new(job(), 1_000);
    let (acts, _) = poor.step(&Input {
        now_ms: 1_000,
        pos: [10.0, 10.0, 0.0],
        product_held: 0,
        money: 8,
        held: &bag(&[]),
        sources: &[merchant(), gather()],
        bench: None,
        bench_spawn: None,
        refused: None,
    });
    assert!(
        acts.iter()
            .any(|a| matches!(a, Act::Say(t) if t.contains("gathering instead"))),
        "{acts:?}"
    );
}
