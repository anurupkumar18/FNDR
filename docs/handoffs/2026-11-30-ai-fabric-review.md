# FNDR AI fabric: review handoff, 2026-11-30

The runtime and source-evidence candidates are published for review on both hosts. No request is merged, no installed application/profile is changed, and the 28 full workflow contracts remain open until production qualification.

## Published state and ownership

- Runtime branch `autoresearch/nov29-fndr`, `bd255d27`: [GitHub74](https://github.com/anurupkumar18/FNDR/pull/74), [GitLab68](https://capstone.cs.utah.edu/fndr/fndr/-/merge_requests/68). GitHub checks pass.
- Integration branch `feat/evidence-aware-ai-fabric`, functional snapshot `39dc3756`, earlier formatting/handoff `40b14823`: [GitHub75](https://github.com/anurupkumar18/FNDR/pull/75), [GitLab69](https://capstone.cs.utah.edu/fndr/fndr/-/merge_requests/69). The formatting followup preserved canonical output for all 89 Rust files before the later history-redaction correction; current functional checks are rerun after that correction. Main check passes afterward. Seven whole-file formatting failures also exist at baseline and remain outside the changed-line cleanup.
- Separate pixel sizing branch `feat/pixel-context-owner`, `6c61308c`: [GitHub76](https://github.com/anurupkumar18/FNDR/pull/76), [GitLab70](https://capstone.cs.utah.edu/fndr/fndr/-/merge_requests/70), targeting the integration branch. Its native/retrieval main-target workflows must run when retargeted; local evidence is separate.
- Root owns integration publishing and final artifacts. Astra reviewed architecture, source authority and native ownership; Tera supplied scoped implementation and independent peer review. Worktrees preserve interrupted work; the original shared checkout was not reset or stashed.

## Verified scope

[Continuation evidence](../evidence/W06/2026-11-30-ai-fabric-continuation.md) records 2,511 native passes with 49 ignored, 1,100 frontend passes, 216 script passes, type/build/main checks and 26 browser journeys. The browser uses mock/preview IPC. Real Qwen/MiniLM review persists three cases, skips one unavailable source and exits normally with zero source/history/vector contract failures. Real Files keeps 20/20 top-one results on 42 synthetic files, including the observed-path join. These are development proofs, not packaged-native or broad human usefulness scores.

[ADR056](https://github.com/anurupkumar18/FNDR/blob/6c61308cc04931e1509dc1949c9d4d7595770818/docs/decisions/056-pixel-owner-context-sizing.md) and its separate branch report record 25 normal-exit pixel processes, 127 exact parsed/input/prompt matches, 59.9%-64.3% common retained/peak RSS reduction and all 16 latency gates passing. Eight resize cycles grow post-warm small-ready RSS 9.56 MiB. There is no UI change in that optimization. Active native prefill cancellation still waits about10.9 seconds; extreme native fallback, actual OOM and small pressured hosts remain unqualified.

Hosted integration CI passed frontend/scripts, retrieval and static analysis at `a55ef7b2`. Its native job could not acquire a macOS runner; GitHub explicitly reported capacity constraints, and the failed job was retried. Recheck the current head before claiming hosted CI green. GitLab reports no head pipeline. The equivalent local locked native suite passes. Hosted frontend CI later exposed a one-millisecond preview expiry assertion; scoped clock freezing preserves its exact duration assertion, with 1,100 current frontend tests passing.

## Critical boundaries and next work

1. Review the stacked requests and their dependency order; do not merge or install without the owner's release decision and remaining gates. Recheck both remote branch tips and current CI, not an older green run.
2. Preserve current-only original policy identity. Unknown merged sources cannot revive historical quotes or use verbatim as a bypass. Every inspector/MCP raw response also strips unauthenticated review_history, including unmerged rows; malformed raw text has no fallback. The previous-descriptions disclosure was removed, with history retained on disk. Inspector/graph omission is deliberate incomplete coverage, not deletion. Existing legacy generated fields on other surfaces need an explicit visibility/migration decision before C04 can close.
3. Qualify exact historical bytes/time/policy binding, native AX/OCR and visual grounding, supported-claim precision together with answerability, false strong matches, duplicate/link usefulness and actual meeting/calendar association.
4. Run overnight energy/restart, real 8 GiB/concurrent-model, native accessibility, long-session frame/thermal and signed/notarized lifecycle qualification. Synthetic fixtures and a 48 GB host cannot substitute.

## Process corrections

Actual Float32 vectors exposed a Lance array-literal failure that text-only fixtures missed; keep real embedding persistence in repair qualification. Overlapping source windows fabricated repetition before inference, so normalize physical lines and preserve qualifiers. A current quote can be inherited under a newer app/title, so authorize its original binding rather than the survivor alone. Match baseline profiles and clock dates to avoid crediting seed-time changes as retrieval gains. Preserve failed runs and distinguish fixture defects, resource tradeoffs and unsupported model claims from successful contract checks.

Open: legacy origin migration and supported-device packaged qualification are the next release blockers, rather than another unmeasured model or embedding-space change.
