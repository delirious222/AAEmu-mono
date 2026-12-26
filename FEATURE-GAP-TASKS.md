# Feature-gap task list — server vs. 1.2 client (prioritized)

Single ordered task list derived from [`rust/CLIENT-DB-GAP-AUDIT.md`](rust/CLIENT-DB-GAP-AUDIT.md)
(2026-10-14). That audit holds the evidence; this file holds the work. Check items off here
as they land and record deviations in `rust/crates/aaemu-game/PORTING.md` per repo policy.

Primary oracle for packet layouts and client logic is now the **unpacked 1.2 `x2game.dll`**
in Ghidra — see the Ghidra section of [`REVERSING.md`](REVERSING.md#tools) for install,
project locations (`ghidra-work/proj-aa12u`, 65 203 functions) and the unpack recipe.
Secondary oracle: the 10.x zone decompile (`Bin64/decompiled/x2game-dev_dedicate.c`).

Priorities: **P0** = finished code that only needs wiring, or cheap guardrails.
**P1** = complete client features with a working oracle. **P2** = rules the shipped data
defines but the server ignores. **P3** = long tail, cleanup, and verify-before-building.
Effort: S ≤ a day, M ≈ days, L ≈ a week or more. Every task ships with the repo's
standard gates (byte-exact packet tests, flow tests, `cargo xtask ci`, live-client check).

---

## P0 — wire what's already built

- [x] **1. Achievements: live producers + entry snapshot** (M) — landed (verified 2026-12-26):
  the entry snapshot runs from `CSNotifyInGame` (`world/session.rs` →
  `social::session::on_notify_in_game_achievements` → `achievement_hooks::initial_snapshot`);
  producers for the wired kinds are live through the `systems::report_achievement(s)` facade
  (per-kind list: the STATUS table in `rust/docs/achievement-hook-audit.txt`);
  `SCAchievementResetedPacket` (0x1ff) is deliberately never sent (documented with a byte-exact
  test in `systems/social/packets/misc.rs` + ratchet baseline entry). Deliberately open: k18
  partial, siege honor of k19, audit questions Q3/Q4/Q6–Q10 (do not fabricate). 88 achievement
  lib tests green.
  Call `achievement_hooks::initial_snapshot` on character select; add record producers for
  the ~55 `char_records` kinds per `rust/docs/achievement-hook-audit.txt`
  (`achievement_manager::back_credit_values` already covers state-like kinds); send
  `SCAchievements/Changed/Completed/ItemSent`; implement or deliberately drop
  `SCAchievementResetedPacket` (0x1ff, only unsent family member). Done when: panel lists
  active achievements, a kill/level/quest event progresses one live, reward item arrives.
- [x] **2. Ranking: request path + persistence** (M) — landed (verified 2026-12-26):
  `CSRankCharacterPacket`/`CSRankSnapshotPacket` are answered by
  `systems/social/ranking_manager.rs` (personal rows + board standings); persistence decided and
  implemented (`character_rank_scores`, `rank_period_payouts`; base +
  `SQL/updates/2026-10-15_aaemu_game_ranking.sql`); arena (`instances/instant_game.rs`) and
  fishing (`economy/fishing.rs`) record at their events; `SCRankRewardMailPacket` /
  `SCRankAlarmPacket` send on period close / alarm crossings. Deviations: PORTING.md
  "Ranking boards". 52 ranking lib tests green.
  Replace log-only `CSRankCharacterPacket` (`systems/services/character_packets.rs:255`)
  with a handler that sends `ranking_runtime::build_personal_rows`/`build_snapshot`;
  decide score persistence (today in-memory/test-only — needs `SQL/updates/…` + base patch
  or an explicit volatile design); record arena and fishing scores at their events; send
  `SCRankRewardMailPacket`/`SCRankAlarmPacket`. Client strings to mine first:
  `RequestRankSnapshots`, `MAX_RANK_SNAPSHOT`, `GetRankInfo` in proj-aa12u.
  Done when: board opens with standings, own row shows, reward mail after a period closes.
- [x] **3. Schedule items: send + claim** (S) — landed (verified 2026-12-26):
  `SCScheduleItemUpdatePacket` (0x1eb) sends on world entry and on the 60 s accrual tick
  (`systems/npcs/schedule_item_session.rs`, wired in `world/session.rs`); the claim is
  `CSTakeScheduleItemPacket` (0x13b) → exactly-once through `ScheduleItemManager` (persistence
  `account_schedule_items`), answered with `SCScheduleItemSentPacket` (0x151). Deviations:
  PORTING.md systems::npcs schedule-items entry (2026-10-15). 98 schedule lib tests green.
  Send `SCScheduleItemUpdatePacket` (0x1eb) built from `build_update_rows` on login and on
  window changes; wire the claim path (`TakeScheduleItem` — find its CS packet/handler in
  proj-aa12u) through `ScheduleItemManager` (persistence to `account_schedule_items`
  already works). Done when: timer bar lists the 32 authored items and a claim gives the
  item exactly once per window.
- [x] **4. CI ratchet for packet coverage** (S) — landed: the `sc-ratchet` job in
  `.github/workflows/rust.yml` runs `tools/opcode_coverage/sc_usage.py --check` against the
  checked baseline plus its unittests; it has been green on `main` since 2026-12-13.
  Originally: land `rust/tools/opcode_coverage/sc_usage.py` counts as a checked baseline
  (today: 108 typeless, 73 never-sent, 340 sent) so the C#-centric PORT-AUDIT's
  "0 missing" can't hide regressions; fail CI when either gap count grows.

## P1 — dead client features, oracle available

- [ ] **5. Second password, end to end** (M)
  Flip fset `Feature::Secondpass`/`IngameshopSecondpass` (`data/features.rs:70-71`) only
  together with the server half: implement `CSSetupSecondPassword` +
  `CSRequestSecondPasswordKeyTablesPacket` (today log-only), add the 8 typeless
  `SCSecondPass*` packets (0x1e3–0x1ea), add MySQL state (hash, fail count, lock/unlock
  times). Layouts/semantics: proj-aa12u (`CreateSecondPassword`, `CheckSecondPassword`,
  `GetSecondPasswordUnlockRemainTime`, …) corroborated by the 10.x zone implementation.
- [ ] **6. Recover `x2game.dll` `.data` (RE enabler)** (S)
  Re-run the live dump (`D:\aa-re\regrade\db-auth\runtime\dump_runtime_modules.py`,
  update PID, add `.data`) against a client started via `Scripts/live-stack.sh`; splice
  into `x2game_unpacked.dll` with `D:\aa-re\client12\rebuild_unpacked.py`; re-analyse in
  proj-aa12u. Unblocks RTTI/vtable naming for every task below. Optionally dump the other
  packed 1.2 DLLs (`crynetwork.dll`, `archeage.exe`) the same way.
- [ ] **7. Packet-layout recovery pass for the 108 typeless SC opcodes** (M)
  In proj-aa12u, locate each client handler (start from the SCOffsets dispatch table and
  the strings already extracted, e.g. `OnMouldList`, `RACING_RESULT`), and record field
  layouts in `rust/CLIENT-DB-GAP-AUDIT.md` §1.1 or a sibling notes file. No server code in
  this task — it de-risks tasks 5, 8, 10, 12, 15, 17 and the P3 triage.
- [ ] **8. Finish battlefields with the in-flight arena work** (M)
  Add `SCInstantGameStatePacket` (0x18d) + `SCInstantGameInviteTimeoutPacket` (0x18f)
  types, verify `SCInstantGameRemainTimePacket`'s unchecked offset against proj-aa12u and
  send it; load `game_score_rules` (35), `game_rule_events` (9), `battle_field_buffs` (11)
  instead of code/`battlefields.json` scoring; check the arena diff line-by-line against
  the mirrored-C#-bug list (double entry charge, corps cleanup keyed 0/1, `AddScore`
  hardcoding). Coordinate with the uncommitted `systems/instances/*` changes — one owner.
- [ ] **9. Quest blockers** (S–M) — mirror-decide + dispositions landed 2026-12-26 (live
  sample pending): `QuestActObjZoneMonsterHunt` formally mirror-decided — zero loaded uses
  (both detail rows' acts point at absent components; the C# defect is documented in
  PORTING.md; the non-score cap and the score branch are now both pinned by tests). The 10
  blocked contexts and the 43 missing-act-target quests are dispositioned in
  `Docs/wiki/Quest-Audit.md` §"Phase 5 dispositions (2026-12-26)": reward-class references
  degrade by design (the engine filters unknown templates), blocker-class references mirror
  absent retail templates (targets not recoverable without the RE oracle; nothing crashes
  at runtime). Remaining: the 622-quest live sample in a phase-2 session.
  Fix or formally mirror-decide `QuestActObjZoneMonsterHunt` never-completes
  (`count > Count` vs capped objective); clear the 10 blocked/no-component quests and the
  43 missing-act-target cases from `quest_audit`; then sample-run the 622 needs-review
  quests live (static audit does not certify playability). Track in
  `Docs/wiki/Quest-Audit.md`.
- [ ] **10. Specialty / trade-pack completion** (M)
  Add `SCSpecialtyGoodsPacket`/`SCSpecialtyRecordsPacket` (0x09a–0x09b), load
  `specialty_bundles`, verify the price formula marked "TODO: Verify this formula"
  (`economy/bridges.rs:640`) against proj-aa12u, implement negotiation bonus and
  labor-by-skill-level, and add the missing `Specialty` config section (C# defaults are
  currently baked in).

## P2 — shipped rules the server ignores

- [ ] **11. CC/buff rules from data** (M) — verified 2026-12-26: 3 of 4 categories done,
  remainder oracle-blocked. `buff_breakers` (661) loads (`data/breakers.rs::load_buff_breakers`)
  with ~15 flow tests incl. a real-data run (`buff_breaker_tests.rs`); `aoe_diminishings`
  (10) loads (`data/plots.rs`) with the recorded provisional compatibility policy (PORTING
  "AoE diminishing compatibility policy" — explicitly not proven retail parity;
  `aoe_policy_*` + real-row tests; live verification phase 2); `buff_mount_skills` (64)
  loads (`vehicles/data.rs`) and gates the vehicle bar (PORTING "Vehicle bar caster",
  exercised by the 2026-11-01 owner run). Remaining `buff_unit_modifiers` (17): PORTING
  "skills-combat#15 leftovers" records the loader mechanics (key through `owner_id`; never
  treat owner_id 9-35 as buff ids), but the condition semantics need the RE oracle — tag
  rows are per-cast checks (buff 362 "죽음의 먹구름" enhances the *next* skill and names the
  tagged skill), the buff_id row (6280+6281 → MoveSpeed -800) and the three unconditional
  7647 rows are passive presence; duplicate rows (360/tag 63, 361/tag 64 ×2) and value-0
  rows (attr 66) are unadjudicated, and the damage-formula insertion point has no native
  citation on this machine — implementing inferred rules would invent semantics (cf. the
  pStat decision, PORTING 262-268). The audit's 168 line "No data-driven
  CC-break/diminishing/mount-buff rules" is stale for the three landed categories.
  Load `aoe_diminishings` (10),
  `buff_breakers` (661, client loader `LoadBuffBreakersRelation`), `buff_mount_skills`
  (64), `buff_unit_modifiers` (17) in `systems/skills/data.rs`; apply diminishing/break
  rules in the buff engine with tests per category.
- [x] **12. NPC groups, linked aggro, interaction/friendship** (M–L) — dispositioned
  2026-12-26 (landed or mirror-decided; no code change): `npc_aggro_links` (643) +
  `aggro_links` (130) load (`npc/data.rs::load_aggro_links`, dedupe + bad-row skip) and
  feed `behaviors.rs::share_group` (AGGROLINK-1: group members help each other even when
  the template declines; data-inferred, capture-pending); `npc_groups`/`npc_group_members`
  load at spawn and drive formation + `aggro_rule_id` 1/2 aggro paths (`ai::group_tests`);
  `ai_files` dispatch is data-driven via `npcs.ai_file_id` (NLua differential over 2 489
  `npc_ai_params` rows), all 15 names are implemented behaviors or no-AI by design
  (`siegeweapon_place`/`bomb`, `flow_tests` pinned), the `param_template` column has no
  consumer (cosmetic); the typeless interaction family is ported byte-exact + flow-tested
  (`PORTING.md` packet table; status/zone/skill-list pins in `flow_tests`), the
  world-interaction subset stays defined-only capture-blocked, `SCNpcFriendship*` has no
  1.2 mechanic (`track_friendship` false for every NPC — nothing to send);
  `quest_monster_groups` (594) is a name-only table with no loader — the hunt mechanism
  uses `quest_monster_npcs` (589/589 ids resolve) + `quest_act_obj_monster_group_hunts` +
  the `events.rs` producer, and its 8 unmapped-group detail rows are dead anyway (all 9
  referencing act rows lack components; adjacent: 79/607 GroupHunt + 306/896 MonsterHunt
  act rows carry missing components — task-9-class data corruption, the live sample covers
  playability). The `CLIENT-DB-GAP-AUDIT.md` 169 line "Linked-aggro and group membership
  not data-driven" is stale.
  Load `npc_aggro_links` (643) + `aggro_links` (130), `npc_groups`/`npc_group_members`
  (158/571), `ai_files` (15); add the typeless interaction packets
  (`SCNpcInteraction*`, `SCWorldInteraction*`, `SCNpcFriendship*`, 0x07c–0x083) using
  `npc_interactions`/`npc_interaction_sets` (114/111). Oracle: proj-aa12u loaders
  `LoadAggroLinkDescs`, `LoadAiFileDescs`.
- [x] **13. Character limits from data** (S) — dispositioned 2026-12-26 (landed; no code
  change): `resurrection_waiting_times` (10) already replaces the hard-coded respawn table
  — 1-based death step + active-siege variant (`combat.rs`; PORTING "death penalty and
  respawn wait", DEATH-1..3 recorded; `npcs.no_penalty` 88 rows kills the penalty;
  integration fixtures use the real rows); `unit_attribute_limits` (21) loads with native
  semantics and applies to character/NPC/vehicle arithmetic (`data/attribute_limits.rs`,
  PORTING "Raw attribute bounds", real-DB pin
  `attribute_limits_real_compact_db_pins_all_21_and_5_rows`); `character_p_stat_limits`
  (5) loads separately — applying it to final attributes would invent a rule (the
  permanent-pStat feature stays open as recorded, PORTING 262-268);
  `allow_to_equip_slaves`/`allow_to_equip_slots` are checked on both equip paths
  (`can_equip_item_on_slave`, refusal `ITEM_NOT_FOR_PET` 204; real-data pins in
  `flow_tests` + `item_effects_tests`). The `CLIENT-DB-GAP-AUDIT.md` 173 line "hardcoded
  or uncapped" is stale.
  `resurrection_waiting_times` (10) replaces hardcoded respawn waits; enforce
  `unit_attribute_limits` (21) and `character_p_stat_limits` (5); check
  `allow_to_equip_slots/slaves` against equip code.
- [ ] **14. Faction/family/expedition dead-packet cluster (~17)** (M): send the
  rename/immigrate/relation/owner/independence results, family title/name, sponsor —
  or prove from proj-aa12u that the 1.2 client never awaits them and delete the types.
  Includes wiring `CSChangeExpeditionSponsor`/`CSUpdateNationalTaxRate` only if a real
  1.2 opcode exists (today `0xfff`, unregistered — verify in proj-aa12u dispatch table).
- [x] **15. Economy feedback packets** (M) — dispositioned 2026-12-26 (mostly landed or
  mirror-decided; remainder oracle-blocked): `SCItemAcquisition` 0x097 is sent behind
  `Loot:AnnounceToParty` (default off, WP-IT1; wire-locked + econ data tests),
  `SCMateEquipmentExpired` 0x127 is defined and sent with the item-timer flow (PORTING 733).
  The other seven are typed-but-never-sent by design with recorded verdicts: `SCCraftFailed`
  (the 1.2 C# never sent it — unfixed "TODO needs fixing"; the client resets craft batches on
  `SCErrorMsg` 148, PORTING 7157/7968-7974), `SCItemTaskNotify` 0x091 (client-only no-op,
  handler logs and returns, PORTING 8995), `SCCraftItemUnlock` 0x0f5 (server never locks craft
  materials, PORTING 8996), `SCItemDetailUpdated` 0x093 (in-place detail changes already travel
  in `SCItemTaskSuccess` update tasks, PORTING 8997), `SCMineAmount` 0x124 (client-only: no Lua
  listener, no native raiser, no data column, PORTING 8999), `SCMailReceiverOpened` /
  `SCMailRemoved` (unused in C#, `mail_packets.rs:182/317`), `SCUnitLootingState` 0x0f7
  (defined + wire-locked, no recorded trigger — capture-pending like ITEM-NOTIFY).
  Oracle-blocked remainder: the three "TODO not verified" craft error pairs (craft.rs:462
  material payout, 677 labor fictitious step, 686 bag-space fictitious step) need proj-aa12u;
  phase 2 resolves them live. Send `SCCraftFailedPacket` and verify the four
  "TODO not verified" craft error pairs against proj-aa12u; add/send
  `SCItemDetailUpdated`, `SCItemAcquisition`, `SCItemTaskNotify`, `SCCraftItemUnlock`,
  `SCMateEquipmentExpired`, `SCMineAmount`, mail live updates
  (`SCMailReceiverOpened`/`SCMailRemoved`), `SCUnitLootingState`.
- [x] **16. Housing live updates** (S–M) — dispositioned 2026-12-26 (mirror-decided;
  enforcement verified): the senders are never-send per the RE oracle (`PORTING.md` packet
  table: `SCHouseBuildPayChanged` 0xbf and `SCHouseOwnerNameChanged` 0xcb have no 1.2
  trigger — the `CSChangeHousePay` C→S opcode does not exist in 1.2, and 1.2 has no
  in-world house rename; `SCHouseFarm` 0xc3 is capture-blocked with farm bookkeeping
  unimplemented, `research/housing.md` WP-F1); the types + byte-exact tests stay
  defined-only. Deco limits are enforced from data already (`housings`
  `deco_limit`/`absolute_deco_limit` hard cap + `housing_deco_limit_elems` group caps,
  `ops.rs` mirrors the client `CanDecorateHouse`; real data consistent — 99/99
  `housing_deco_limit_id` resolve to `housing_deco_limit_elems` ids; `access_tests` pins
  both error paths). The `CLIENT-DB-GAP-AUDIT.md` 181 line "Deco limits not enforced from
  data" conflated the unused name-only `housing_deco_limits` table (12 id+name rows, zero
  consumers) with the enforced limits data.
  Send `SCHouseBuildPayChanged`, `SCHouseFarm`, `SCHouseOwnerNameChanged`; enforce
  `housing_deco_limits` (12).
- [ ] **17. Racing / time trials** (L): implement from 1.2 data (`race_tracks` 2,
  `race_track_shapes` 14) + typeless `SCRaceCond/Racing/RacingResult` (0x1f6–0x1f8).
  No 10.x oracle (feature removed there) — proj-aa12u is the only reference
  (`X2Racing`, `RACING_STATE/CONDITION/TEXT`). Includes the racing ranking board
  deliberately excluded from `ranking_runtime`.
- [x] **18. Real payment/premium state** (M) — dispositioned 2026-12-26 (premise stale;
  landed + owner-decided): the premium-until-2030 hard-code is a C# artifact — C# used
  `new DateTime(2030, 1, 1)` as a placeholder end for all accounts; the owner decided
  2026-11-03 that the configured default premium is permanent (`net/connection.rs:51-53/66-69`),
  and the Rust server loads the real payment from `aaemu_game.accounts` with a data-driven
  `premium_state` (method + `[start, end]`, end 0 = permanent). PORTING 1471 = done (C# never
  loaded `premium_grades`/`premium_benefits`/`premium_configs`/`pcbang_buffs` and sent the
  hard-coded `SCUpdatePremiumPoint(1,1,1)`); premium.rs loads + applies all four (grades loaded
  but not applied — recorded, the client derives the grade from the point, `FUN_397a7d10`;
  configs drive the deactivate/disconnect transitions; benefits feed the TimedRewards labor
  fallback; pcbang_buffs' one active row grants the VIP buff), pinned at `accounts.rs:424`.
  The AA-point wallet decision is recorded (PORTING 598-601: AA prices + shortage cover gone,
  error codes 592/775 kept, `CSICSBuyAAPointPacket` deliberately unhandled; the cited
  `cash_shop.rs:944` "not implemented" is stale — the line is pagination now).
  `SCPremiumPointChanged`/`SCICSExchangeRatio` are defined + wire-locked with no send sites =
  the task's gate-off branch realized via the fset bits (`AaPoint` 44 / `BmMileage` 43,
  configurable, Kr12 test `features.rs:386-389`). Adjacent recorded gaps: premium queue lanes
  (PORTING 2498-2499, capture-pending `CAEnterWorld.flag` premium-entrance bit).
  Load `AccountPayment` instead of
  premium-until-2030 for everyone (`net/connection.rs:38`, `services/accounts.rs:168`);
  read `premium_benefits/configs/grades`; decide the AA-point wallet
  (`cash_shop.rs:944` "not implemented") and send `SCPremiumPointChanged`/
  `SCICSExchangeRatio` or gate them off in the fset (`AaPoint`, `BmMileage` bits).

## P3 — long tail and hygiene

- [x] **19. Verify-before-building set** (S each) — dispositioned 2026-12-26 (verified;
  no code change): moulds confirmed data-empty (`moulds`/`mould_packs`/`mould_pack_items`
  exist with 0 rows in compact.sqlite3; no authored content elsewhere) → won't-fix
  (`SCMouldList/Asked` 0x1ee/0x1ef stay opcode-constant-only, no packet type); demo mode
  confirmed data-empty (all seven `demo*` tables 0 rows) → won't-fix (`SCShowDemoModeUi`
  0x1b8 opcode-constant-only);
  `SCGmDump*` 0x19a–0x19e / `SCDumpCombatStat` 0x08a / `SCDumpCombatInfo` 0x1ad /
  `SCAiDebug` 0x1c3 classified won't-fix (GM/debug diagnostics, no player-facing parity);
  indun premise stale — channel-select + client-driven flows implemented and flow-tested
  (`CSSelectSysInstanceChannelPacket` 0x13d → `SCLoadInstance` + the SC 0x207 channel
  dialog, queued-while-loading included, `flow_tests.rs:1250+`; `indun_zones` 20 /
  `indun_rooms` 13 / `indun_actions` 104 / `indun_events` 70 rows loaded).
- [x] **20. Remaining packet triage** (M, can split) — dispositioned 2026-12-26 (verified;
  no code change; ratchet baseline unchanged at 67 typeless / 51 never-sent — verdicts only,
  nothing implemented or dropped; the "108+73" in the text below was already stale). Sent and
  closed (all these families had already landed): `SCCastingDelayed` (PORTING 405-434, RE
  `FUN_397ca570`, `cast_delay_tests`; capture-pending WP-1 = other recipients),
  `SCBuffUpdated` (buffs.rs), `SCCooldowns` (skill.rs:434; M15 client-verified, PORTING
  7161), `SCSkillUpgraded` (skills/progress), portal family `SCPortalDeleted` 0x05e /
  `SCUnitPortalUsed` 0x060 / `SCNaviTeleport` 0x15c / `SCCharacterPortals` 0x05b /
  `SCPortalInfoSaved` 0x05d (all sent), bounty `SCUnitBountyMoney` (trial.rs:482; bounty CS
  entries 0x11f/0x120 added, PORTING 7165), jury (verdict logic `calculate_jail_time` /
  `finalize_verdict`, PORTING 881, tests cover all six verdicts, 3137; `SCInviteJury` /
  `SCSummonJury` / `SCJuryBeSeated` sent), scheduled events `SCScheduledEventStarted/Ended`
  0x1ec/0x1ed (schedule_events.rs:88/119, layouts PORTING 897/901). Verdicts already
  recorded: `SCUnitMovements` = M19 doc-only unsent (PORTING 7176; writer mirrored
  models/movement.rs:720, only caller a test :1145, no-per-entry-type-byte quirk PORTING
  5732; production sends `SCOneUnitMovement`), `SCAbilityExpChanged` deliberately never sent
  — the client handler adds the amount itself and `SCExpChanged(shouldAddAbilityExp)` would
  double count (PORTING 4753-4755), `SCPlaytime` + `SCIdleKick` no-ops — the client kicks
  itself from `SCInitialConfig.idleKickTime` (PORTING 5411-5418, WP-J; unit UNKNOWN, needs
  one real-client run), `SCBotSuspectArrested`/`SCSuspectGoingBotTrial` owner won't-fix
  2026-11-08, typed and unsent by design (PORTING 9017-9022; layout deviation M26 PORTING
  7164), `SCKnockBackUnit` by design — characters are left to the client because "a server
  packet doubles the displacement," NPCs are displaced server-side (movement.rs:347-348).
  New won't-fix verdicts: `SCAboxTeleport` 0x1a2 — no trigger in scope (the only abox code
  is the unused `ABOX_DESTROY` task-type constant, item_task.rs:17; no C# sender recorded),
  `SCSearchList` 0x04f — no 1.2 trigger (`CSSearchListPacket` is the 0xfff debug sentinel,
  "not registered in 1.2", log-only with no handler), the UCC/emblem game-side family
  (`SCEmblemUploaded/Downloaded`, `SCUccCharacterNameLoaded/Checkec`, `SCDoodadUccData/
  String` — 6 typeless) — the feature lives on the stream server (`stream/ucc.rs` = port of
  `UccManager` + `UccIdManager`, upload `start_upload`/`upload_part`/`confirm_default_ucc`,
  `stream/s2c.rs` TC* packets; `TCDownloadEmblem` is a C# stub never sent — mirrored as a
  stub), gimmick joints `SCGimmickGrasped/ResetJoints` (2 typeless) — no server trigger in
  the 1.2 lineage (the module sends `SCGimmickMovement` manager.rs:1032 +
  `SCGimmickJointsBroken` world/mod.rs:603; grasp/reset-joints are client-physics
  notifications; RE-revisitable via proj-aa12u). Remainder attribution: the 67 typeless
  belong to task 7 (RE layout pass); the 51 never-sent are the verdicts above + tasks
  5/12/15/16/17/18 ownership (RE / data-inert / capture-pending / mirror-decided /
  gate-off) + the UI-notification packets (PORTING 886). Original task text: UCC/emblem
  family (`SCEmblemUploaded/Downloaded`, `SCUcc*`, `SCDoodadUcc*`), gimmick joints
  (`SCGimmickResetJoints/Grasped`), movement/combat (`SCUnitMovements` — writer exists,
  test-only; `SCCastingDelayed`, `SCBuffUpdated`, `SCKnockBackUnit`), portals
  (`SCPortalDeleted/Used`, `SCNaviTeleport`, `SCAboxTeleport`), jury verdict count +
  bounty senders (types exist), `SCPlaytime`, `SCSearchList`, `SCCooldowns`,
  `SCAbilityExpChanged`/`SCSkillUpgraded`, scheduled-event started/ended (0x1ec–0x1ed).
  Close each as implemented or documented won't-fix so the 108+73 lists shrink to a
  deliberate remainder (feeds task 4's ratchet).
- [x] **21. Items data verdicts** (M) — dispositioned 2026-12-26 (verified against
  `D:\ArcheAge 1.2\game\db\compact.sqlite3` (121 MB, probed read-only) + loader code;
  no code change). USED (loaded + consumed): `item_recipes` 2816 (`craft_learning.rs`
  `CraftRecipes`; PORTING 8591-8600 skips 49+1 rows; the 1.2 client reads the mapping
  itself, X2G:14785); socket family `item_sockets` 123 / `item_socket_num_limits` 372 /
  `item_socket_level_limits` 108 (`data/items.rs:592/601/609`, socketing logic + error
  codes PORTING 3867-3881); `item_proc_bindings` 51 (`items.rs:969` — a Rust addition,
  the C# never loaded this table; PORTING 2658); `item_cap_scale_forbids` 1340
  (`items.rs:999`; client RE `FUN_395ac620`/`FUN_395a72d0`, PORTING 672); the whole
  `item_conv_*` family — 9 tables, 3184 rows (the task's "~923" counted only
  ppack_members+rpack_members+products; convs 315 / sets 2 / ppacks 315 / products 305 /
  reagents 1240 / filters 84 / members 304+304) — loaded as `ItemConversionGameData`
  (`economy/items_data.rs:1-6/44/156-188`) and consumed by the `item_conversion` effect
  (`item_effects.rs:1255`); `tagged_items` 1066 (`skills/data/zone_rules.rs:39`;
  `tagged_skills`/`tagged_buffs` loaded too); the mate pack family `mate_equip_slot_packs`
  3 / `mate_equip_packs` 8 / `mate_equip_pack_items` 71 / `mate_equip_pack_groups` 191
  (`mate_equipment_data.rs`; client check `FUN_395ac760` behind FeatureSet bit 78,
  `mate_equipment.rs:290`); newbie/equip packs `character_equip_packs` 10 /
  `equip_pack_cloths` 1712 / `equip_pack_weapons` 533 (`character_templates.rs:286/299/324`)
  + `equip_pack_body_parts` 364 (`npc/data.rs:930`); craft-pack rules `craft_pack_crafts`
  4130 (`craft_data.rs:151`) + `doodad_func_craft_packs` (`doodad/data.rs:517`).
  DROPPED (no server rule; client-UI mirrors): `craft_packs` 150 (id+name display catalog
  only — the rules ride the two loaded tables above); `merchant_packs` 263 (catalogs come
  from `merchants`/`merchant_goods`, `npc/data.rs:980-984` per the client join
  strings.txt:13227; the one derived rule — the siege gate for packs 224/225 — is
  implemented + tested with name-inferred ids, PORTING 6165-6178; name/owner_npc_id/
  kind_id have no consumer); `item_dyeings` 52 (dyeing consumes `dyeable_items` defaults,
  `bridges.rs:1781` + `dye_tests`; the per-item colour catalog is client UI);
  `item_open_papers` 551 (the server's open-paper feature is `doodad_func_open_papers`,
  loaded at `doodad/data.rs:1043`; the item→page mapping has no consumer — likely a
  client self-read like `item_recipes`); the slave pack tables `slave_equip_packs` 4 /
  `slave_equip_slots` 92 / `slave_equipment_equip_slot_packs` 11 (the C# `SlaveGameData`
  scope excludes them, PORTING 1403; slave equipment is ported at template/packet/state
  level — PORTING 592/834, M24 7162). VESTIGIAL (already recorded):
  `physical_enchant_abilities` is absent from compact.sqlite3 (the 86-row/11-NPC figure
  is the full 1.2 DB; only the one `doodad_func_renew_items` row is here) — PORTING
  3903-3910 owner verdict: EU 1.2 had regrade only, the C# actions logged. proj-aa12u
  loader names were not needed: every verdict rests on Rust loader code + PORTING RE
  citations. Original task text: per-table keep/load/ignore decision for
  `item_recipes` (2 816), `item_conv_*` (~923), socket limits (`item_sockets` +
  `item_socket_num/level_limits`), `item_proc_bindings`, `item_dyeings`,
  `item_open_papers`, `item_cap_scale_forbids`, `tagged_items`, `craft_packs`,
  `merchant_packs`, mate/slave equip-pack tables, `physical_enchant_abilities` —
  several may be client-UI mirrors; proj-aa12u loader names settle which are rules.
- [x] **22. Chat/name data** (S) — dispositioned 2026-12-26 (use/drop verdicts recorded;
  no code change): USED — `allowed_name_chars` (2352 rows; loader with a missing-table guard
  at `character_templates.rs:431`, whitelist opt-in via `characternameuseallowedchars`,
  `config.rs:126` — the stock client enforces the table itself) and `blocked_texts` (24 rows;
  `load_blocked_names` `:453`, `check_name` rows, independent of the name regex); PARTLY
  USED — `slash_commands` (171 rows): the `skill_id` column gates craft learning
  (`craft_learning.rs:48`), the command/function text is client-side UI; DROPPED —
  `slash_functions` (47), `chat_spam_rules` (1) + `chat_spam_rule_details` (30),
  `replace_chats` (17) / `replace_chat_keys` (42) / `replace_chat_texts` (67): zero server
  references — the server runs its own spam rate limiter (`connection.rs:327`
  `chat_spam_last` per-channel timestamps) and text replacement is client-side.
  Original ask: use or drop `allowed_name_chars`, `blocked_texts`,
  `chat_spam_rules`(+details), `replace_chat*`, `slash_commands/functions`.
- [x] **23. Client-file/physics remainder** (M–L) — reconciled + dispositioned
  2026-12-26 (doc-only change; no code). `ZONE-PHYSICS-USAGE.md` was stale and is now
  reconciled against the code: brush/vegetation loading landed (`collision/cells.rs`
  `read_brushes`/`read_vegetation`/`read_vegetation_groups`), doodad/house colliders
  landed (`doodad_colliders` default on, `collision/config.rs:66-68`), terrain holes
  landed (`collision::terrain_is_hole` `mod.rs:376-382`), and §4 items 1–7 all landed
  (collision service, fall-damage zone cap `collision/fall.rs`, movement verification
  `move_verify.rs`, skill geometry, ship collision damage `contacts.rs`/`cry.rs:547`,
  placement surface rules via `npcs/terrain_surface.rs` + `surface.xml`, `.bai` nav with
  terrain heights `geodata/manager.rs:54`). Stale §2.2 rows fixed + §2.7/§4 status
  rewritten. Remaining sub-items dispositioned: terrain surface types are half landed —
  `surface.xml` placement rules work (`placement.rs:216-236`), but `cover.ctc` + CGF
  material surface types are not loaded so collision-hit surface ids are −1
  (`mod.rs:693-695`, query has no production caller); the missing half is ORACLE-BLOCKED
  (cover.ctc format in the `D:\aa-re` notes + client query `sub_394B6660`).
  visareas-as-volumes and `entities.xml` level entities: won't-read (client-side portal
  culling; server areas/gimmicks are DB- and world-template-driven, no known 1.2 gap).
  Wheeled-vehicle physics: deferred — §4 item 8 is the doc's own lowest priority, the
  `WheelAngVel` wire mirror exists (`models/movement.rs:504-543`), and no 1.2 gameplay
  consumer was found (carriages are path-driven). Original task text: terrain surface
  types (`cover.ctc`, today surface-id = −1), visareas/indoor geometry, terrain holes,
  wheeled-vehicle physics; reconcile `ZONE-PHYSICS-USAGE.md` §2.7/geodata gaps with
  current code (brush/vegetation loading already landed — the doc is stale).
- [x] **24. Mirrored-bug re-decisions** (S each) — dispositioned 2026-12-26 (all six
  re-decided; one code-comment edit): FIXED with the C# deviation recorded — trade
  one-sided/whole-stack (the offered amount moves and larger stacks split, `trade.rs:56/639/
  1266-1267` "(the C# moved the whole item)"; both directions preflighted before anything
  is applied so a trade can never leave one side paid with nothing back, `trade.rs:1081-
  1095`; amount-based tests in `trade_tests.rs`), loot dice (highest roll wins — PORTING
  5749-5758, the client presents the roll as an item bid: ui_texts 4305/4318/2412 +
  `loot_dice.alb` bytecode), stacked-item DB-row duplication (PORTING 5762-5768
  merge-release, mirroring the fork's C# `47a3a9e77`, + 5776-5779 load-row removal,
  upstream #1189), auction ExpireDate sort (PORTING 4701-4704, 2026-10-19: `end_time` not
  `PostDate`), mail count (PORTING 2607-2609: `mail::count_unread_mail_for` at enter world,
  2026-11-08); KEEP-MIRRORED with the why documented — double visibility packets
  (`world/mod.rs:848-852` note extended: a removal for an id the client no longer tracks is
  a client-side no-op, so the duplicate is player-invisible and wire fidelity is kept;
  siblings documented in the same family: gimmick double-remove `world/mod.rs:657`, child
  flow "as in C#" `world/mod.rs:779-780`). Original ask: trade completes one-sided/
  whole-stack, loot dice lowest-roll, stacked-item DB-row duplication, auction ExpireDate
  sort, mail count always 0 at select, double visibility packets; list lives in
  `PORTING.md` "C# bugs noticed".
- [x] **25. Schema and doc hygiene** (S) — dispositioned 2026-12-26 (verified; no code
  change): `mails_items` is already resolved in migration history (created 2020-04-30,
  dropped by `SQL/updates/2020-05-10_aaemu_game_mails.sql:20`); `cash_shop_item` is dead
  (zero production references — superseded by the `ics_*` cash-shop tables; only the
  2019-05-07 migration creates it, never dropped) and is left as-is — migrations are
  immutable history, the table is inert, and the verdict is recorded here rather than
  rewriting SQL; `CLIENT-FEATURE-GAPS.md` deleted 2026-12-26 (HANDOFF §2); the
  `achievement-hook-audit.txt` header is current (producers tracked under `systems/social/`,
  WIRED producers live — no "untracked WIP" text remains); `db_character.rs:602` is portal
  SQL now, the "later phase" comment is gone; login limits are already config
  (`character_slots.rs` `DEFAULT_MAX_CHARACTERS_PER_ACCOUNT` feeds
  `Login:MaxCharactersPerAccount` + `Characters:MaxPerAccount`; purchased slots add via
  `accounts.extra_character_slots`). Adjacent stale comments flagged, then fixed the same day (the comments now point at
  where the features live): `db_character.rs:396` "mail returns are a later phase"
  (mail_return landed: `mail.rs`/`mail_character.rs`/`bridges.rs`), `:665` quest
  evaluation "later phase" (`quests/acts.rs` `request_evaluation` + `engine.rs`
  `ResetDailyQuests` live), `:331` houses (loaded with NPC spawns, `housing/mod.rs:100`;
  deletion wired at `:397`). Original ask: drop or
  use dead MySQL tables `cash_shop_item` and `mails_items` (`SQL/updates/…` + base files);
  refresh stale headers; login limits become config.
