# ADR 054: Read graphs from current source authority

Status: implemented; focused fixtures verified, release-wide qualification recorded separately.
Date: 2026-11-30.
Decision authority: delegated engineering choices with peer review.

The live Graph panel could render and cache a response delivered after a privacy change. Its five insight-graph commands bypassed the separately guarded legacy graph projection. A second defect made endpoint filtering insufficient: node upserts replace source IDs while edge deduplication retains existing relationships, so a private relationship could survive after both endpoints acquired permitted sources.

## Decision

Treat stored graph rows as candidates, not authority. [The admitted read projection](../../src-tauri/src/ipc/commands/graph.rs) holds Store source admission while loading exact, nonredirected current parents and publishing the result. It checks every listed source dependency with the existing visibility predicate. Missing, blocked, deleted, unsupported and oversized dependency sets are omitted.

Reads request at most 1,501 node candidates and 4,501 edge candidates to detect truncation, retain at most 1,500 nodes and 4,500 edges, and rehydrate at most 4,096 distinct parents in batches of 64. These are bounded subsets, not complete-vault coverage. Traversal, clustering and centrality run on the authorized projection; direct node and path commands use the same boundary. Computation and serialization occur before the short synchronous privacy publication gate. Source admission remains held through the final generation check, with no model, embedding or filesystem work inside it.

A currently permitted parent does not authenticate its old generated project, topic, decision, context or relationship fields. Earlier generation could have copied an untracked neighbor. The read projection therefore creates a fresh minimal record containing native identity/session/URL metadata and reconstructs only Memory, URL and Session associations. It never reuses stored semantic labels, arbitrary metadata, conflict flags or confidence. The fixed association weights are display weights, not model-confidence or factual-verification scores. URL nodes retain the existing truncated display-label identity; they do not establish exact target or file-revision identity.

Legacy semantic graph coverage is explicitly incomplete. An explicit project constraint cannot be satisfied by this projection: project reads remain empty/incomplete, and MCP graph context returns a project-associations-unavailable reason even when a start node is supplied. It must not silently broaden to an unscoped neighborhood. Unscoped native neighborhoods and source-card navigation remain available. MCP capability descriptions reflect this boundary rather than advertising project/wiki/conflict synthesis.

## Publication and renderer state

The five UI commands return value, policy stamp and coverage together. [useGraph](../../src/domains/memory-vault/useGraph.ts) subscribes before dispatch, invalidates displayed graph and cache on a newer policy generation, and rejects stale completions. Cache invalidation also prevents an older loader from repopulating the cache after clearing it.

A result can reveal a newer generation before its event arrives. That advances the watermark and performs the same invalidation; otherwise the delayed event could be ignored while old labels remained visible. A privacy revision clears [panel selection, inspector and path state](../../src/domains/memory-vault/MemoryCardsPanel.tsx) in a layout effect. Neither cached reloads nor a new path result can restore an old selected detail.

Fresh explicit historical UI reads during capture pause/private mode follow Search's retained-source visibility semantics. Transitions invalidate earlier responses; capture pause does not erase permitted history. Existing MCP private-mode denial remains. MCP graph reads perform the same current-source and final-publication checks; unscoped context traversal never falls back to stored private metadata.

## Evidence and tradeoff

The native regression creates a private Project-to-URL edge, then overwrites the endpoint source lists with separate permitted parents. The result retains a permitted Memory-to-URL association while excluding the private relationship and generated Project node. It also covers deletion and permitted historical reads during pause/private mode. The MCP fixture uses real extracted Memory/URL/Session nodes, with private/unbacked edges, hidden seeds and an explicit unsupported project constraint. Both targeted cases passed in the integrated native run.

Frontend hook/cache tests cover delayed stale responses and a newer detail response arriving before its policy event. The rendered panel regression in `598fb51a` uses a newer path result while older detail and inspector remain selected, then reloads the graph. Temporarily removing the panel revision cleanup made this test fail on stale detail reappearing; restoring it passed the 20-test panel suite and TypeScript check. Test counts from overlapping focused runs are not additive.

This deliberately removes legacy generated semantic relationships from the current read surface. It is not a migration that proves their ownership, a complete graph, a cross-table crash transaction, or a guarantee of zero renderer transport delay. [ADR 043](043-privacy-publication-generations.md) defines publication generations; [ADR 051](051-source-admitted-projection-erasure.md) defines source-admitted writes and erasure.

Open: richer semantic relationships need explicit source-owned dependencies and a measured coverage/relevance gate before returning to this graph view.
