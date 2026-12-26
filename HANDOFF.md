# HANDOFF.md — State of the repo and goals for the next coder

> **Date:** 2026-12-26. Living document — update §2 (current state) as work lands, then commit.
> Audience: AI coding agents and humans picking this repo up cold. Conventions live in
> [`AGENTS.md`](AGENTS.md); this file is the *where-we-are and what-to-do-next* layer on top.

## 1. Read in this order

| # | Doc | What you get |
|---|---|---|
| 1 | [`AGENTS.md`](AGENTS.md) | Repo conventions: packet map, crate layout, domain model, task routing, build/test rules |
| 2 | [`FEATURE-GAP-TASKS.md`](FEATURE-GAP-TASKS.md) | The prioritized server backlog (P0–P3) with per-task acceptance oracles |
| 3 | [`playerbots/docs/BOT-INTELLIGENCE-AUDIT.md`](playerbots/docs/BOT-INTELLIGENCE-AUDIT.md) | Bot decision-layer roadmap; P0–P6 all implemented 2026-12-22/23; §9 "what not to do" is binding |
| 4 | [`REVERSING.md`](REVERSING.md) | Where the 10.x reference binaries, decompiles and RE notes live (porting oracle material) |
| 5 | [`rust/LIVE-TESTING.md`](rust/LIVE-TESTING.md) | Private MySQL, live servers, headless test client, C#-vs-Rust parity method |
| 6 | [`Docs/wiki/Home.md`](Docs/wiki/Home.md) | User-facing wiki (published to GitHub Wiki by `.github/workflows/wiki-sync.yml`, **develop branch only**) |

Per-crate docs: `rust/crates/aaemu-game/{README,PORTING,CONTRIBUTING-PORT}.md`,
`rust/crates/aaemu-physics/README.md` (+`oracle/README.md`, `tests/golden-12/README.md`),
`rust/crates/aaemu-login/README.md`, `playerbots/{README,docs/DESIGN,docs/OPERATING,docs/ISSUES,docs/DATA-FORMATS}.md`.

## 2. Current state (2026-12-26)

- **Branch/remote:** local `main` tracks `origin/main`
  (`origin` = `https://github.com/delirious222/AAEmu-mono`, the personal mirror and push target on
  this machine; also configured: `bots`, `stsiakal` — do not push to those without asking).
  Note: `AGENTS.md` §"Git remotes" describes an *upstream* setup (`aaemu12`, lane worktrees at
  `D:/aaemu-wt`) that does not exist on this machine; trust `git remote -v`.
  **⚠️ 2026-12-26: history was rewritten twice** (`git filter-repo`: first the gguf, then the
  >100 MB `playerbots-data` strip below), so *every* commit hash changed — old hashes quoted in
  notes (e.g. `173fde416` → `31daf8ce3`, `9017e96f9` → `c54705537`, `9264b7531` → `36052de51`)
  no longer resolve. `git status` shows a huge SHA-level ahead/behind because origin still holds
  the pre-rewrite graph; content is identical. Pushing therefore requires
  `git push --force origin main`. filter-repo also removed the `origin` remote and all remote refs
  as a safety measure; `origin` was re-added and the upstream restored (`bots`/`stsiakal` refs
  untouched).
- **CI on `origin/main` was red** since 2026-12-13 (rustfmt, clippy `-D warnings`, build & test)
  — **green again as of the 2026-12-26 force push** (Build & Unit Test #4, 14m12s). Root causes
  fixed in commit `31daf8ce3` (ex-`173fde416`, 36 files; pushed 2026-12-26): rustfmt reflow
  of 12 `sc_packet!` files, 38 `needless_range_loop` fixes (aaemu-physics + aaemu-game), 2
  config-guard tests aligned with the tuned shipped configs, FEATURE-GAP task-4 checkbox.
  Verified locally: `cargo fmt --all --check` clean, `cargo clippy --workspace --all-targets
  --locked -- -D warnings` clean, `cargo test --workspace --locked` → **6060 passed / 0 failed /
  382 ignored** (the 382 ignored need a live stack; see `rust/LIVE-TESTING.md`).
- **✅ History rewrite done (2026-12-26):** `Ministral-3.Q4_K_S.gguf` (2.05 GB) dropped from all
  refs via `git filter-repo --invert-paths --path Ministral-3.Q4_K_S.gguf --force` (installed with
  `py -m pip install git-filter-repo`; the exe is **not on PATH** — invoke it by full path under
  `%LOCALAPPDATA%\Python\pythoncore-3.15-64\Scripts\`). `.git` shrank ~2.1 GB → ~241 MB; graph
  verified intact (merge commit preserved, `git log --all -- …gguf` empty). Caveat: the gguf was
  *tracked* in HEAD, so filter-repo's final checkout deleted it from disk; it was recovered
  byte-identical (2,053,250,432 bytes) from the pre-rewrite bundle
  `C:\Users\Marvin\AAEmu-mono-pre-filter-repo-20261226.bundle` (2.1 GiB — delete once the force
  push is verified). The file is gitignored (`.gitignore:25`).
- **✅ Second rewrite done (2026-12-26): `playerbots-data` >100 MB strip — owner chose
  local-only.** `git filter-repo --invert-paths` dropped `playerbots-data/nav_main_world.bin`
  (217 MB), `playerbots-data/heights_main_world.bin` (166 MB) and the accidental nested
  duplicate dir `playerbots-data/playerbots-data/` (26 files, zero unique — every file had a
  top-level twin; likely a wrong-cwd `bake --out` run) from all refs. Both .bin files were
  restored to disk byte-identical (227,739,392 / 174,325,824) and are now gitignored —
  local-only, re-bakeable (`playerbots bake`, `playerbots/docs/DATA-FORMATS.md`). Verified:
  4774 commits intact, no blob >100 MB anywhere in the repo (reachable + all-objects scans),
  `.git` 240 → 102 MB; safety bundle `C:\Users\Marvin\AAEmu-mono-pre-bin-strip-20261226.bundle`
  (238 MB) kept until the push is verified. HEAD is `36052de51` (ex-`9264b7531`).
- **✅ Push executed + CI green (2026-12-26):** the owner reversed the earlier "leave as-is"
  choice the same day — strip the paths, keep the files local-only, force push.
  `git push --force origin main` ran after the strip (the two .bin files never reached GitHub
  and exceed its 100 MB blob limit); the nested duplicate dir was cleaned up in the same pass.
  `origin/main` == local HEAD (`b9ba9135d`), 0/0 ahead/behind. CI on the rewritten history:
  **Build & Unit Test #4 green** (14m12s — the red-since-2026-12-13 streak is broken), Docker
  Images #2 green (6m50s), CodeQL #6 green (19m13s — all three workflows green on the
  rewritten history). Cleanup done: both bundles (2.1 GiB pre-filter-repo + 238 MB
  pre-bin-strip) deleted 2026-12-26 on owner confirmation.
- **Config hygiene:** tuning was committed into shipped `app/Configurations/*.json` twice, each time
  breaking guard tests that were then realigned. Machine-specific values belong in gitignored
  `Config.Local.json` (see `Docs/wiki/Documentation-Maintenance.md`) — prefer that for future tuning.
- **Doc cleanup (2026-12-26):** deleted `rust/CLIENT-FEATURE-GAPS.md` (stale 2026-10-13 audit,
  explicitly superseded by `rust/CLIENT-DB-GAP-AUDIT.md`) and `Docs/wiki/Tutorial.md` (orphan stub,
  linked from nothing); references in `.gitignore`, `REVERSING.md` and `FEATURE-GAP-TASKS.md`
  updated accordingly.
- **Phase 1 verified (2026-12-26):** FEATURE-GAP tasks 1–3 (achievements, ranking, schedule
  items) were already implemented in the tree — the backlog checkboxes were stale. Confirmed by
  code walk + suites (88 / 52 / 98 lib tests green for the three areas; full `aaemu-game` lib
  4895 passed / 0 failed / 348 ignored); deviations already recorded in `PORTING.md`. Checked off
  in `FEATURE-GAP-TASKS.md` with evidence pointers; open items listed under §4 Phase 1.
- **Phase 3 (CI upgrades) landed (2026-12-26):** toolchain pinned via `rust-toolchain.toml` at the
  repo root (channel `1.100.1` + rustfmt/clippy — the exact versions verified locally; fmt/clippy/
  test jobs print their versions); coverage ratchet added to the `coverage` CI job
  (`rust/tools/coverage_ratchet/`, baseline **79.12%** = 269 199/340 244 lines, measured locally
  on windows-msvc — if the first ubuntu CI run measures lower, refresh the baseline from the
  number the failure message prints). The Windows matrix in clippy/test **already existed** (the
  old "ubuntu-only" note was stale). `cargo deny` deferred.
- **Phase 4 (code health) audit complete (2026-12-26):** unwrap census via new
  `rust/tools/unwrap_audit/` + `rust/docs/unwrap-audit.txt`: aaemu-game runtime code has
  **0** non-test `.unwrap()`s (the old "~3 145" counted inline test code); the 42 sites in
  login/commons/physics are all accepted-class (mutex/config-guarded/infallible) — zero
  panics on client or DB input. TODO/FIXME triaged (100 in src, not 166; none stale;
  `move_verify.rs` has none). playerbots clippy cleaned (8 warnings) + CI-enforced.
  Details and the `.expect()` follow-up decision: §4 Phase 4.
- **Phase 5 started (2026-12-26): quest blockers (FEATURE-GAP task 9, owner pick).** The
  §4 suggested order is stale (a guild hall exists nowhere; battle pets/airships/siege/
  group dungeons/cash shop are already built) and the P1/P2 checkboxes are stale in both
  directions; the RE-oracle tasks need the Ghidra machine, which this one lacks. Fresh
  `quest_audit` run (DB SHA unchanged): 10 blocked contexts, 43 quests / 113 missing act
  targets, 622 needs-review. `QuestActObjZoneMonsterHunt` formally mirror-decided (zero
  loaded uses; score branch newly pinned by a test); the contexts and quests are
  dispositioned in `Docs/wiki/Quest-Audit.md`. The 622-quest live sample defers to phase 2.
  Details: §4 Phase 5.
- **Phase 5 (2026-12-26, task 16 dispositioned — no code change):** housing live-update
  senders mirror-decided never-send (`PORTING.md:9000-9002`: no 1.2 trigger /
  capture-blocked, farm bookkeeping unimplemented); deco-limit enforcement already wired
  and real-data consistent (99/99 `housing_deco_limit_id` resolve; `access_tests` pins both
  error paths); the audit's "not enforced from data" line conflated the unused name-only
  `housing_deco_limits` table with the enforced limits data. Task 16 checked off; next
  candidates: task 12 aggro-links data, task 15 economy-feedback senders.
- **Phase 5 (2026-12-26, task 12 dispositioned — no code change):** aggro-links + group
  data is loaded and consumed (`load_aggro_links` → `share_group` AGGROLINK-1; formation +
  `aggro_rule_id` 1/2 paths, `ai::group_tests`); `ai_files` dispatch is data-driven via
  `npcs.ai_file_id` (NLua differential; `param_template` cosmetic); the interaction family
  is ported byte-exact + flow-tested (world-interaction subset capture-blocked;
  `SCNpcFriendship*` data-inert — `track_friendship` false everywhere);
  `quest_monster_groups` is name-only (hunts use `quest_monster_npcs`, 589/589 resolve).
  Audit line 169 is stale. Adjacent find: 79/607 GroupHunt + 306/896 MonsterHunt act rows
  carry missing components (task-9 class). Task 12 checked; next candidates: task 13
  character limits, task 11 remainder, task 15 senders.
- **Phase 5 (2026-12-26, task 13 dispositioned — no code change):** character-limit data
  is fully landed — data-driven respawn waits + siege variant (real-row integration
  fixtures), attribute caps with native semantics + real-DB pin, pStat limits loaded
  (final-attribute application deliberately not invented; permanent-pStat feature open as
  recorded), `allow_to_equip_*` checked on both equip paths with real-data pins. Audit
  line 173 is stale. Task 13 checked.
- **Phase 5 (2026-12-26, task 11 verified — 3 of 4 categories done):** `buff_breakers`
  (loader + ~15 flow tests incl. real data), `aoe_diminishings` (loader + recorded
  provisional policy; live verification phase 2), `buff_mount_skills` (vehicle-bar gate,
  owner-run exercised). `buff_unit_modifiers` (17) stays open: loader mechanics recorded
  (PORTING 470-478) but condition semantics (per-cast tag vs passive presence;
  duplicate/value-0 rows; formula insertion point) need the RE oracle — inferred rules
  would invent semantics. Task 11 stays open.
- **Phase 5 (2026-12-26, task 15 dispositioned):** economy feedback packets mostly landed or
  mirror-decided — `SCItemAcquisition` sent (config-gated), `SCMateEquipmentExpired` sent
  (timer flow); `SCCraftFailed` + six others never-sent by design with PORTING verdicts
  (C# unused / client-only / no server action / done elsewhere); `SCUnitLootingState`
  capture-pending, wire-locked. Oracle-blocked remainder: the three "TODO not verified" craft
  error pairs (craft.rs:462/677/686) need proj-aa12u. Task 15 checked.
- **Phase 5 (2026-12-26, task 18 verified — premise stale, landed + owner-decided):** the
  2030 premium end was a C# placeholder; the owner decided 2026-11-03 that the default premium
  is permanent, and the real payment loads from `aaemu_game.accounts` (PORTING 1471 done;
  premium tables loaded + applied, pinned at `accounts.rs:424`). AA wallet decision recorded
  (PORTING 598-601); point-change packets gated off via fset bits (tested). Task 18 checked —
  **Phase 5 is complete**; the owner push decision landed the same day (see above).
- **P3 S-batch dispositioned (2026-12-26, tasks 19/22/24/25 — one code-comment edit):**
  moulds + demo mode confirmed data-empty (tables exist, 0 rows) → won't-fix; the GM/debug
  dump family classified won't-fix; the indun channel-select premise is stale (implemented
  + flow-tested, `flow_tests.rs:1250+`). Chat/name verdicts: `allowed_name_chars` /
  `blocked_texts` used (loaders landed, whitelist config-gated), `slash_commands.skill_id`
  used (craft-learning gate), `slash_functions` / `chat_spam_rules`(+details) /
  `replace_chat*` dropped (zero server refs; the server runs its own rate limiter,
  `connection.rs:327`). Task 24: five of the six mirrored bugs were already re-decided/
  fixed (trade split + both-side preflight, loot dice, stacked rows, auction `end_time`,
  mail count); double-visibility is keep-mirrored with the rationale added to the
  `world/mod.rs:848-852` note. Task 25: every named item resolved (`mails_items` dropped
  in migration history, `cash_shop_item` dead but inert — migrations left immutable,
  headers current, login limits already config); adjacent stale `db_character.rs` comments
  (`:331/:396/:665`) fixed the same day — they now point at where the features live.
  Details: §4 Phase 5.
- **Task 20 closed (2026-12-26, remaining packet triage — no code change):** every named
  family verified against the ratchet baseline (67 typeless / 51 never-sent, unchanged —
  verdicts only): sent-and-closed (`SCCastingDelayed`, `SCBuffUpdated`, `SCCooldowns`,
  `SCSkillUpgraded`, portals, bounty, jury, scheduled events 0x1ec/0x1ed), verdicts already
  recorded (`SCUnitMovements` M19, `SCAbilityExpChanged` PORTING 4753, `SCPlaytime`/
  `SCIdleKick` 5411, bot-trial owner won't-fix 9017, `SCKnockBackUnit` movement.rs:347),
  and four new won't-fix verdicts (`SCAboxTeleport` — no trigger in scope; `SCSearchList` —
  no 1.2 trigger, the CS packet is a 0xfff debug sentinel; the UCC/emblem game-side family —
  the feature lives on the stream server; gimmick joints — client-physics notifications).
  Remainder: typeless → task 7, never-sent → tasks 5/12/15/16/17/18 + recorded verdicts.
  Details: FEATURE-GAP task 20.
- **Task 21 closed (2026-12-26, items data verdicts — no code change):** probed
  `D:\ArcheAge 1.2\game\db\compact.sqlite3` + loader code; USED: `item_recipes`, the
  socket family (all three tables), `item_proc_bindings`, `item_cap_scale_forbids`, the
  whole `item_conv_*` family (3184 rows, `ItemConversionGameData`), `tagged_items`, the
  mate pack family, newbie/equip packs, craft-pack rules (`craft_pack_crafts` +
  `doodad_func_craft_packs`); DROPPED (client-UI mirrors, no server rule): `craft_packs`
  (name catalog), `merchant_packs` (catalogs ride `merchants`/`merchant_goods`; the siege
  gate is implemented), `item_dyeings`, `item_open_papers`, the `slave_equip_*` tables;
  `physical_enchant_abilities` absent from compact (vestigial verdict stands, PORTING
  3903-3910). Details: FEATURE-GAP task 21.
- **Task 23 reconciled + closed (2026-12-26, doc-only):** `ZONE-PHYSICS-USAGE.md` was
  stale — brush/vegetation loading, doodad/house colliders, terrain holes and §4 items
  1–7 all landed since it was written; the doc is now reconciled against the code (stale
  §2.2 rows fixed, §2.7 gap list + §4 status rewritten). Remainders dispositioned:
  `cover.ctc`/CGF material surface types oracle-blocked (surface-id = −1 stands; format
  in the `D:\aa-re` notes, client query `sub_394B6660`), visareas-as-volumes +
  `entities.xml` won't-read (client-side portal culling / DB-driven server equivalents,
  no known 1.2 gap), wheeled vehicles deferred (§4 item 8 is the doc's own lowest
  priority; the `WheelAngVel` wire mirror exists, no 1.2 consumer found). Details:
  FEATURE-GAP task 23.

## 3. Verify before you commit (run from `rust/`)

```powershell
cargo fmt --all --check                                  # CI rustfmt is strict
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked                          # expect 6061 pass / 0 fail
cargo test -p aaemu-physics                              # golden/DLL-oracle tests: bit-exactness
```

- Toolchain: pinned by `rust-toolchain.toml` (repo root; channel `1.100.1` + rustfmt/clippy).
  rustup switches every cargo/rustup command inside the repo to it, locally and on CI alike —
  formatting drift between rustfmt versions caused the Dec 13 red. The CI jobs print their
  versions ("Toolchain versions" steps) so a silent fallback is visible. Bump the pin
  deliberately (verify fmt/clippy/test first). Coverage runs need
  `rustup component add llvm-tools-preview` (the rust.yml coverage job does this for the
  pinned toolchain).
- Packet coverage ratchet: `rust/tools/opcode_coverage/sc_usage.py` feeds the `sc-ratchet` CI job;
  every new `sc_*` send site must be registered there (Python 3.15.3 is on PATH on this machine —
  verified 2026-12-26).
- Coverage ratchet: `rust/tools/coverage_ratchet/coverage_ratchet.py` feeds the `coverage` CI job
  (lcov LF/LH totals vs `coverage_baseline.json`, may only grow; refresh deliberately with
  `--update-baseline --measured-on ...`; logic tests: `python -m unittest test_coverage_ratchet`).
- Playerbots: `cargo test -p playerbots --lib` from `playerbots/` (1830 pass at P6); clippy
  `-D warnings` is clean and CI-enforced (`playerbots-clippy` job, added 2026-12-26). Note:
  `cargo fmt --all --check` in `playerbots/` currently fails on pre-existing drift (~15 files,
  rustfmt 1.100.1 chain/struct reflow; measured 2026-12-26) — CI does not fmt playerbots;
  reformat deliberately in one commit if a fmt job is ever added.

## 4. Goals, in priority order

### Phase 0 — Unblock the push (partially done 2026-12-26)
1. ~~Rewrite history to drop `Ministral-3.Q4_K_S.gguf`~~ ✅ done — see §2; the pre-rewrite
   bundle was deleted 2026-12-26 (owner confirmation).
2. ~~Blocked~~ **Resolved 2026-12-26:** the owner chose local-only — the second filter-repo pass
   stripped the two >100 MB `playerbots-data/*.bin` files + the nested duplicate dir (§2); both
   .bin files are back on disk (byte-identical) and gitignored. `git push --force origin main`
   executed and **CI is green** (Build & Unit Test #4, 14m12s; Docker Images #2 green; CodeQL #6
   green, 19m13s — all three workflows on the rewritten history). Backup bundles deleted
   2026-12-26 (owner confirmation).
3. Optional: move the tuned values from shipped `app/Configurations/*.json` into `Config.Local.json`
   and restore guard-test expectations.

### Phase 1 — Server feature P0s (from `FEATURE-GAP-TASKS.md`) — ✅ landed, verified 2026-12-26
Tasks 1–3 (achievements, ranking, schedule items) were **already implemented** in the tree —
the backlog checkboxes were stale (the descriptions predate the landing commits). Verified by
code walk + suites: 88 / 52 / 98 lib tests green for the three areas (full `aaemu-game` lib
4895 passed / 0 failed / 348 ignored); deviations already recorded in `PORTING.md`
("Ranking boards", the systems::npcs schedule-items entry, the achievement rows). Checkboxes
updated in `FEATURE-GAP-TASKS.md` with pointers. Still open: live-stack verification of the
three "done when" oracles (fold into the Phase 2 live session), the achievement audit's
unresolved questions Q3/Q4/Q6–Q10 (`rust/docs/achievement-hook-audit.txt` — do not fabricate),
k18 partial and siege-honor k19 (deliberate).

### Phase 2 — Bot live verification (owed per audit §10 / Step 6)
1. Restart the bot farm; confirm the 10-minute `BotMetrics` log, the `[central] enabled = true`
   flip and the potion asks behave (P6 items never live-verified).
2. Run the A/B harness (`metrics::compare`, ≥15 min per cohort): Central planner vs local scoring;
   only keep the default flip if deaths/hour ↓ and quests/hour ↑.
3. Adopt the audit §6 metric table as standing output (deaths/hr, quests/hr, goal switches/hr,
   score calibration).

### Phase 3 — CI upgrades — ✅ done 2026-12-26 (except the optional item)
- Windows build job: **already existed** — clippy and test have run `ubuntu-latest +
  windows-latest` for a while (the "currently ubuntu-only" note was stale).
- Toolchain pin: `rust-toolchain.toml` (repo root) pins channel `1.100.1` + rustfmt/clippy;
  rustup applies it to every cargo command in the repo (verified: `rustup show active-toolchain`
  in `rust/` reports the override; `cargo fmt --all --check` clean under it). fmt/clippy/test
  jobs print versions so a silent fallback to a runner default is visible. Coverage job adds
  `llvm-tools-preview` to the *pinned* toolchain (components belong to that toolchain, not the
  runner's stable).
- Coverage ratchet: `rust/tools/coverage_ratchet/` — lcov LF/LH totals vs checked-in
  `coverage_baseline.json` (**79.12%**, 269 199/340 244 lines, `main @ 4fc91426a`, local
  windows-msvc, cargo-llvm-cov 0.9.4); wired into the `coverage` job with its 15 unit tests.
  ⚠️ CI measures on ubuntu: cfg-gated platform code can shift the total; if the first run
  reports a lower number, refresh the baseline from the failure message and commit it.
- `cargo deny`: deferred — dependency count does not justify it yet.

### Phase 4 — Code health — ✅ audit done 2026-12-26 (follow-up: `.expect()` policy decision)
- **Unwrap policy audit:** done — reproducible census (`rust/tools/unwrap_audit/`, 15 unit
  tests) + `rust/docs/unwrap-audit.txt`. Result: aaemu-game runtime code has **0** non-test
  `.unwrap()`s (the "~3 145" figure counted inline `#[cfg(test)]` code; raw lines anywhere in
  game src: 8 529). The 42 sites in login (39) / commons (1) / physics (2) are all
  accepted-class: 37× `Mutex::lock().unwrap()`, 2× guarded `as_*_mut().unwrap()` (login
  config), 2× length-matched infallible `try_into().unwrap()`, 1× guarded `area_off.unwrap()`.
  **Zero panics on client-supplied packets or DB rows — nothing to fix.** Follow-up (owner
  decision, out of phase scope): `.expect()` is the same panic class — 817 non-test sites in
  game (worst: spawn_manager 45, inventory 38, chat 28), 180 in physics, 6 login, 3 commons;
  exact census with `unwrap_audit.py --expect`.
- **TODO/FIXME triage:** done — 100 marker lines in `rust/crates/*/src` (the old "166"
  included docs/JSON; 53 more outside src, deliberately kept). `move_verify.rs` carries none
  (stale hotspot claim). Every marker read and classified: ~85 are "TODO (C#)" provenance of
  mirrored 1.2 limitations, craft.rs ×4 are verification-status notes (phase 2 resolves
  them), rest benign. **No stale TODO found; nothing fixed or removed.**
- **playerbots clippy:** done — 8 warnings cleaned (6× redundant `homepage`, 1× unused
  `anyhow` dep in aa-proto, 1× elidable lifetime in a supplies.rs test helper);
  `cargo clippy --workspace --all-targets -- -D warnings` exits 0; lib tests 1830 pass; new
  `playerbots-clippy` CI job enforces it (ubuntu, pinned toolchain, `--locked`).

### Phase 5 — Content (owner picked: quest blockers, task 9) — dispositions landed 2026-12-26
The suggested order (group dungeons → trade runs → guild hall → battle pets → airships →
siege → cash shop) is stale: a guild hall exists nowhere in code or backlog; battle pets
(mates), airships (transfers), siege (dominion), group dungeons (`systems/instances`, incl.
indun) and the cash shop are already built. FEATURE-GAP P1/P2 checkboxes are stale in both
directions (11/13 largely done, 18 appears done — unverified; 5/12/16/17 genuinely open),
and the RE-oracle tasks (5/7/8/10/14/15/17) need the Ghidra machine — `D:\aa-re`/`ghidra-work`
are absent here; `CLIENT-DB-GAP-AUDIT.md` is the only oracle on this machine.
**Landed (task 9):** fresh `quest_audit` run (DB SHA unchanged) + `QuestActObjZoneMonsterHunt`
mirror decision (both branches pinned by tests; the score-branch test is new) + formal
dispositions of the 10 blocked contexts and the 43 missing-act-target quests — see
`Docs/wiki/Quest-Audit.md` §"Phase 5 dispositions (2026-12-26)". Workspace gate after the
test addition: 6061 passed / 0 failed / 382 ignored.
**Remaining in task 9:** the 622-quest live sample (phase-2 session, with the bot farm).
**Task 16 dispositioned (2026-12-26, no code change):** the housing senders are
mirror-decided never-send (`PORTING.md:9000-9002` — `SCHouseBuildPayChanged` /
`SCHouseOwnerNameChanged` have no 1.2 trigger, `SCHouseFarm` is capture-blocked with farm
bookkeeping unimplemented); deco-limit enforcement already exists (`housings`
`deco_limit`/`absolute_deco_limit` + `housing_deco_limit_elems`, `ops.rs` mirrors the
client `CanDecorateHouse`) and is real-data consistent (99/99 `housing_deco_limit_id`
resolve; `access_tests` pins both error paths); the `CLIENT-DB-GAP-AUDIT.md` 181 line
conflated the unused name-only `housing_deco_limits` table with the enforced data. Task 16
checked off.
**Task 12 dispositioned (2026-12-26, no code change):** every portion landed or
mirror-decided — `npc_aggro_links`/`aggro_links` loaded + consumed (`share_group`,
AGGROLINK-1 capture-pending), `npc_groups`/`npc_group_members` drive formation + aggro
rules (`ai::group_tests`), `ai_files` dispatch data-driven via `npcs.ai_file_id` (NLua
differential; `param_template` cosmetic; `siegeweapon_place`/`bomb` no-AI by design,
`flow_tests` pinned), interaction packets ported byte-exact + flow-tested (world-interaction
subset capture-blocked; `SCNpcFriendship*` data-inert — `track_friendship` false for every
NPC), `quest_monster_groups` name-only (hunts use `quest_monster_npcs`, 589/589 resolve;
its 8 unmapped-group detail rows are dead anyway — all 9 act rows lack components).
Adjacent data find: 79/607 GroupHunt + 306/896 MonsterHunt act rows carry missing
components (task-9-class corruption; the 622-quest live sample covers playability).
`CLIENT-DB-GAP-AUDIT.md` 169 "not data-driven" is stale. Task 12 checked off.
**Task 13 dispositioned (2026-12-26, no code change):** all four items landed —
`resurrection_waiting_times` drives the respawn wait + siege variant (DEATH-1..3 recorded,
real-row integration fixtures), `unit_attribute_limits` applies with native semantics
(real-DB pin), `character_p_stat_limits` loads separately (final-attribute application
would invent a rule; permanent-pStat feature open as recorded), `allow_to_equip_slaves/slots`
checked on both equip paths (`ITEM_NOT_FOR_PET` 204; real-data pins). Audit line 173
"hardcoded or uncapped" is stale. Task 13 checked off.
**Task 11 verified (2026-12-26, no code change):** 3 of 4 categories done —
`buff_breakers` (loader + ~15 flow tests incl. real data), `aoe_diminishings` (loader +
provisional policy recorded as not-proven-retail-parity; live verification phase 2),
`buff_mount_skills` (vehicle-bar gate, exercised by the 2026-11-01 owner run).
`buff_unit_modifiers` (17) stays open, oracle-blocked: PORTING 470-478 records the loader
mechanics + the owner_id 9-35 trap, but the condition semantics (per-cast tag checks vs
passive presence; duplicate rows 360/63 + 361/64; value-0 attr-66 rows; damage-formula
insertion point) have no native citation on this machine — implementing inferred rules
would invent semantics (cf. the pStat decision). Audit line 168 stale for the three landed
categories. Task 11 stays open.
**Task 15 dispositioned (2026-12-26, no code change):** `SCItemAcquisition` (sent behind
`Loot:AnnounceToParty`) and `SCMateEquipmentExpired` (sent, item timers) landed. The other
seven are typed-but-never-sent by design with recorded verdicts — `SCCraftFailed` (C# never
sent it; the client batch reset already works via `SCErrorMsg` 148), `SCItemTaskNotify`
(client-only no-op), `SCCraftItemUnlock` (nothing to unlock), `SCItemDetailUpdated` (done
elsewhere via `SCItemTaskSuccess`), `SCMineAmount` (client-only, nothing to send),
`SCMailReceiverOpened`/`SCMailRemoved` (unused in C#), `SCUnitLootingState` (no recorded
trigger — capture-pending, wire-locked). Oracle-blocked remainder: the three "TODO not
verified" craft error pairs (craft.rs:462/677/686) need proj-aa12u; phase 2 resolves them
live. Task 15 checked.
**Task 18 verified (2026-12-26, no code change):** premise stale — the premium-until-2030
end was a C# placeholder (`new DateTime(2030, 1, 1)` for all accounts); the owner decided
2026-11-03 that the configured default premium is permanent (`connection.rs:51-53/66-69`),
and the Rust server loads the real payment from `aaemu_game.accounts` with a data-driven
`premium_state`. PORTING 1471 = done (C# never loaded the premium tables and sent a
hard-coded `SCUpdatePremiumPoint(1,1,1)`); premium.rs loads + applies `premium_grades`
(loaded, not applied — recorded; the client derives the grade), `premium_configs`
(deactivate/disconnect transitions), `premium_benefits` (TimedRewards labor fallback) and
`pcbang_buffs` (VIP buff), pinned at `accounts.rs:424`. AA wallet: decision recorded
(PORTING 598-601 — AA prices gone, `CSICSBuyAAPointPacket` unhandled); the cited
`cash_shop.rs:944` TODO is stale. `SCPremiumPointChanged`/`SCICSExchangeRatio` wire-locked,
no send sites = the gate-off branch via fset bits (Kr12 test). Task 18 checked.
**P3 S-batch dispositioned (2026-12-26, tasks 19/22/24/25 — one code-comment edit):** the
verify-before-building set confirmed moulds/demo data-empty (won't-fix) and the indun
channel-select premise stale (implemented + flow-tested); chat/name verdicts recorded
(used: `allowed_name_chars`, `blocked_texts`, `slash_commands.skill_id`; dropped:
`slash_functions`, `chat_spam_rules`(+details), `replace_chat*`); all six task-24 mirrored
bugs re-decided (five already fixed with recorded deviations; double-visibility
keep-mirrored, why added to the code note); task 25's named items all resolved with the adjacent stale comments fixed the
same day. Tasks 19/22/24/25 checked. **Task 20 closed**
(packet triage — every named family sent-and-closed, verdict-recorded, or won't-fix-
documented; baseline unchanged, remainder attributed to task 7 + tasks 5/12/15/16/17/18).
**Task 21 closed** (items data verdicts: per-table USED/DROPPED/vestigial recorded from
compact.sqlite3 probes + loader code; no code change).
**Phase 5 is complete.** Every in-scope P1/P2 backlog item is dispositioned (done,
annotated-open tasks 9/11, or oracle-blocked); the whole P3 long tail is dispositioned
too — the S-batch (19/22/24/25), tasks 20/21 (packet triage, items data) and task 23
(client-file/physics: doc reconciled; remainders oracle-blocked / won't-read / deferred).
The owner's push
decision landed the same day (local-only strip + force push — §2 / §4 Phase 0) and CI is
verified green (§2); the bundle cleanup is done (both bundles deleted 2026-12-26, §2).
Oracle-blocked
remainders: task 11
`buff_unit_modifiers` semantics, task 15 craft-error pairs (craft.rs:462/677/686), tasks
14/17, P1 5/6/7/8/10 (task 6 is the RE enabler for all of them). Phase 2: 622-quest live
sample, AoE-policy live verification, premium queue lanes + `SCUnitLootingState` trigger
(both capture-pending), the deferred economy/achievements/`.expect()` list below.

## 5. Constraints and gotchas

- **Never** `.unwrap()`/panic on client-supplied packets or DB rows; match existing error handling.
- `cargo fmt --all` before committing; CI fails on any drift. Clippy runs `-D warnings`.
- `aaemu-physics` is a bit-exact CryPhysics port with golden/DLL-oracle tests — behavior changes
  need oracle re-runs, not just unit tests.
- Config guard tests are coupled to shipped `app/Configurations/*.json`; change both together or
  move values to `Config.Local.json`.
- The wiki (`Docs/wiki/`) publishes to GitHub Wiki only on pushes to **develop**; `_Footer.md` and
  the Home.md link graph are load-bearing — don't delete wiki pages without checking `Home.md` links.
- Playerbots: do **not** upgrade the LLM director (Ministral is chat-only by design, audit §9);
  do not enable/disable `[central]` without A/B measurement; do not change `data/rotations/*.json`
  without a live test.
- `Ministral-3.Q4_K_S.gguf` (repo root) is gitignored going forward — never re-add it or any
  >100 MB file to history.