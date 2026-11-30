# ADR 051: Recheck source ownership before writing derived context

Status: implemented; focused native fixtures pass, integrated release evaluation remains open.
Date: 2026-11-30.
Decision authority: Kunj delegated engineering choices.

## Decision

A queued projection used to recreate graph or context rows from a supplied snapshot after its memory was deleted or replaced. `context_runtime::sync_memory_record` and queued insight-graph commits now acquire the Store's parent write-admission guard, reload the exact nonredirected parent, check current visibility and the original policy generation, and derive from that current row. The guard remains held through child writes. It contains no model inference, embedding, or guarded parent mutation.

The graph queue's serialized nodes and edges are hints, not write authority. Extraction is recomputed from the admitted parent. Context-pack retrieval and lazy activity creation run before admission; the subsequent child-only read/build/persist phase holds admission. Public context deltas use the same boundary, while proactive sync calls an already-admitted helper to avoid recursive locking. Returned context and proactive event publication also recheck the short synchronous policy gate.

Cached entity aliases have no source dependencies. Fresh projections therefore use canonical names and IDs derived from the current candidate instead of allowing an unattributed alias cache to supply a name or confidence. Knowledge-page compilation filters its activity dependencies through current source authorization.

## Erasure and recovery

Store exact, domain, source/import, retention, soft-delete and delete-all paths clean derivatives while holding the same admission guard. Source-linked activity and decision rows are removed. An insight node containing the erased source is removed in full, even when it lists additional sources: its label and metadata cannot be attributed separately. Incident edges are removed before the node so a failed write remains retryable. Scans use a fixed query stream with batches of at most 64 rows, not an accumulated node-ID list.

Legacy timeline nodes, project summaries, knowledge pages, aliases and saved context packs/deltas lack complete ownership or cap their source lists. Actual erasure resets these shared caches. This can temporarily remove unrelated graph/context displays; retained source cards remain and can rebuild context through normal admitted sync and explicit graph backfill. A real-store fixture deletes one source, refuses its stale projection, preserves another source, and successfully rebuilds that survivor's graph and project context. A nonexistent exact ID does not trigger a cache reset.

Source parents are removed after derivative cleanup. The existing immediate-prune path now also includes context tables; a logical delete alone is not a secure-disk-erasure claim. The old unordered insight cleanup pass is removed because it could replay a stale multi-source node after the admitted deletion.

## Validation and limits

Real-store fixtures cover deleted, missing, blocked and redirected parents; stale caller payloads; queued deletion ahead of projection; unattributed alias contamination; graph queue re-extraction; shared-cache reset; and survivor recovery. Context regression passes 27 tests; Store regression passes 55, deletion 8, and review 62. Production main compilation passes. The earlier focused projection run passes 19 tests, and the existing deletion fixture was updated to assert the intentional shared-cache reset rather than preservation of an unattributed session node.

The gate orders cooperating in-process writers; it is not a cross-table crash transaction. Unrelated legacy graph writers and read surfaces still require their own source authorization audit. Cached activity that remains authorized can retain its historical derived wording; this change does not convert that wording into evidence or establish broad generated-answer quality. An existing activity-cache hit does not yet lazily rebuild a missing graph node, so automatic cache recovery on a static vault remains unqualified. The remaining release question is whether representative capture and deletion replay meets the user's recovery, latency and resource expectations.
