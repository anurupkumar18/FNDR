# ADR 048: Checkpoint review output with its source claim

Status: implemented; focused synthetic tests passed, whole-workflow release qualification pending.
Date: 2026-11-30.
Decision authority: Kunj delegated engineering choices.

## Decision

A restart must not repeat a completed review or publish output from an obsolete source. `memory_review/jobs.rs` stores a versioned claim in the same memory row as the reviewed description. One conditional Lance UPDATE publishes the proposed description, retained prior interpretation and terminal checkpoint together; there is no separate publish/checkpoint crash gap.

The key combines memory identity, retained-source SHA-256 and pipeline version. Operational job metadata, prior generated history and embedding manifests are excluded from that source digest. The digest describes the retained source fields, not a file-byte revision. Each attempt has an opaque claim UUID and a ten-minute recovery lease. A crashed owner can be replaced after lease expiry, and its old row comparison cannot overwrite the new owner. Three failed attempts quarantine the input. Exponential retry delay is capped at thirty minutes. Explicit retry resets failed/quarantined work; changed source or pipeline version creates new work. Unknown job formats fail closed.

Successful changes and meaningful no-ops are both terminal. A no-op preserves prior generation/history and does not count as an improvement. Missing source text never reaches the model. Failure preserves source and prior description. History capacity quarantines the proposed rewrite without truncation. These are resumability and preservation guarantees, not proof that model interpretations are true or more useful.

`daily.rs` scans at most 64 rows per minute through a bounded database query across retained days. Its best-effort offset wraps and resets on process restart; correctness lives in per-row claims. Compaction or concurrent inserts can move offsets, so the scanner repeats rather than claiming stable pagination. The in-memory queue holds at most 256 scheduling hints. The existing worker admits at most one job per 45-second tick; missed ticks are skipped after sleep. No operating-system wake or sleep-prevention task is added.

A controlled provider carries cancellation and a sixty-second deadline through native admission, prefill, generation and repair. Policy-generation changes and the review Off switch cancel in-flight work; Off then On does not revive it. Cooperative cancellation cannot preempt a single native decode call. Pause also cancels current review. A scheduling preference save is serialized through the config writer and commits in memory only after save succeeds; it does not change the privacy generation. Existing config files default review On. Manual retries can run while background review is Off, but obey current privacy, pause, pressure and model contention gates.

The existing status surface gains the saved switch, last scan time and counts for its most recent bounded page. Counts are not vault totals. Manual retry inspects one page and admits at most eight jobs within a 120-second admission window; one already admitted job can continue to its sixty-second deadline. Ordinary daily manual runs also have bounded scans/work. The UI must not describe these as full-vault results.

## Validation

The frozen synthetic store fixtures cover crash-after-claim recovery, stale owner publication, completed/no-op reopening, three failures and explicit retry, changed source, generated-history exclusion, concurrent delete/private-mode ABA, Off/On cancellation, failed preference save, older-day catch-up and bounded backlog. The real crate passed 61 memory-review tests and one backward-compatible configuration test. A real pinned Lance planner error on the negated i64 minimum was fixed by omitting unbounded scan endpoints rather than passing a rounded Float64 literal.

No owner vault was read. Physical process-kill coverage at every storage boundary, retained-history survival through all capture merges, wall-clock jump policy, thermal/memory/disk/user-return qualification, energy/capture latency and quality comparison remain separate gates. The existing pressure heuristic checks pause, battery saver, battery/charger and CPU; it is not a complete idle/thermal governor.

## Tradeoff

The lease favors bounded recovery over pretending a crashed native call can be reclaimed immediately. Same-row completion avoids a cross-store transaction, but policy and storage writes remain separate boundaries: current permitted source reads and conditional source matching remain necessary. The remaining assumption is that capture consolidation and other full-row writers preserve or invalidate the retained job/history metadata under the shared write protocol.
