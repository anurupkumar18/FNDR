# Investigate Rank Three integration checkpoint

## State

The original Investigate feature is commit `37c9c9d0` on `gh/feat/investigate`. It is not in GitHub main. This isolated worktree is detached at GitHub main `58dea7a8f5fb573ad56b3f9683839371fcc0511b` and contains the port as uncommitted changes. The shared checkout and original feature worktree were not changed by the port. The assignment writeup is in the shared checkout at `docs/reports/2026-11-25-rank-three-evaluation.md`.

The port keeps main's newer Ask conversation and puts Investigate in its composer and answer cards. Dismissing a case returns to the conversation. Leaving Search & Ask ends the active case, so reopening does not restart it. A citation opens the expanded memory after the current permitted index loads. Investigate's decision was renumbered from ADR 039 to ADR 041 because main already uses 039 for file finding.

Native testing exposed automatic repair merging unrelated calendar events with identical URL prefixes. Capture continuity now keys on the whole parsed URL path and query, excluding the fragment. The old first-three-segment helper was deleted. This improves precision but can retain separate records where query parameters vary; evaluate other sources before broadening the rule.

## Verified and remaining

See `docs/evidence/W06/investigate-native-2026-11-25.md` for commands, exact native results and limits. In brief: 36 Investigate unit tests, three real-store integration tests, 79 capture tests, 1,060 frontend tests, typecheck, build, the 12-check vault gate and the office-PM retrieval gate passed. Native testing covered positive and absent topics, Stop, cited-memory navigation, a synthetic to-do, confirmation for six places, and opening one localhost place. The app was also tested without a Vite server.

The demo bundle and capture-paused office-PM profile are local ignored artifacts under `src-tauri/target/`. Use `scripts/demo/run-investigate-demo.sh` to relaunch after quitting FNDR; it supplies the isolated profile and refuses to launch if another FNDR is running. Never open the demo bundle directly, because it needs that profile environment. The existing app was left open on the synthetic case.

Automatic maintenance still merges same-source memories from different moments. On the synthetic profile, the case shrank from 16 memories and three recorded completions before maintenance to 10 memories and one completion afterward. It did not include the unrelated hiring event after the URL fix. This is a temporal-fidelity limitation, not proof of complete long-term coverage. Real-vault usefulness, large-store latency and the actual six external destinations remain unverified. The retrieval gate also reported four real queries marked weak and one no-match query marked strong.

## Follow-up

1. Review the uncommitted diff and run any integration checks required for the target branch. No PR, merge or push has been made.
2. Investigate preserving distinct time-separated evidence through automatic repair before claiming complete historical continuity. Make that a separately evaluated behavior change; do not rewrite the owner's vault without its required safeguards.
3. The demo profile is synthetic and already reflects one maintenance pass. Rehearse the observed 10-memory case and explain its cited completion. Do not promise the original 16-memory count after maintenance.
4. The submission uses the user-provided 50-hour monthly total; weekly totals were not provided.

## Process note

A symlink to shared `node_modules` caused duplicate Vitest instances, so use a worktree-local dependency copy. To free space, only inactive incremental compiler caches older than 30 days and task-created synthetic scratch profiles were removed. Rust builds used `CARGO_BUILD_JOBS=2`. The owner vault was used only through the quality gate's disposable copy.
