# Investigate Rank Three integration checkpoint

## Current work

Investigate is implemented in the isolated `codex/investigate-rank-three` worktree. The feature and maintenance fix were committed in `5443ebf6`, then the current GitLab and GitHub main histories were merged in the worktree. Check `git log` and both remote tips for the current integration state rather than relying on this checkpoint for publication status. The shared checkout has unrelated uncommitted work and must not be reset or switched.

Automatic repair used to merge same-source observations across time and rebuild the store through `delete_all`, which also dropped verbatim text and chunks. It now preserves rows and refreshes low-signal embeddings through conditional, column-specific writes. Full-table reclaim and screenshot deletion are deferred because they can race with concurrent edits or file references. Existing screenshot files, including legacy paths outside the app-owned folders, may remain and need a safe cleanup protocol. Existing merge checkpoints are not resumed or removed. Non-finite stored embeddings are skipped by this guarded update. Capture-time merging, omitted source-backed statements and chunk-only matches can still limit the history a case sees; previously merged records cannot be recreated by this fix.

## Demonstration and evidence

The synthetic app and profile are local ignored artifacts in this worktree. With FNDR quit, run `scripts/demo/run-investigate-demo.sh` to provide the isolated profile and model paths. Do not launch the bundle directly. The profile starts with capture paused. For the walkthrough see `docs/reports/2026-11-25-investigate-demo.md`.

On the fresh profile, the native case showed 16 memories and three recorded completions before and after a complete automatic reclaim. `docs/evidence/W06/investigate-native-2026-11-25.md` records the tests, actual model and store usage, prior losses, and limitations. The submission writeup is in the shared checkout at `docs/reports/2026-11-25-rank-three-evaluation.md`; its time total is the user-provided 50 hours for the month.

## Remaining limits

Real-vault usefulness, large-store latency and completion recall remain unmeasured. Earlier deleted or merged evidence is not restored. The unrelated mail-import date fixtures failed the broad Rust run after their fixed dates aged outside the scan window; the helper deadline test timed out both in the full run and when run alone. GitLab SSH timed out, but authenticated HTTPS worked. Always recheck both main tips and resolve divergence in an isolated worktree.
