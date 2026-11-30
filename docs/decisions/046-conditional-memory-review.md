# ADR 046: Preserve source edits and prior memory interpretations

Status: implemented; focused tests passed, vault-quality gate pending.
Date: 2026-11-30.
Decision authority: Kunj delegated the engineering decision. Team review not recorded.

## Problem

Memory review awaited inference and then used merge_insert. A deleted row could be inserted again, and a new extraction could be overwritten by a stale review. Generated descriptions also appeared in their own structural-grounding reference, so an invented URL could validate itself on the next review.

## Decision

`storage/lance_store/review_write.rs` performs one conditional Lance UPDATE against the persisted fields observed before inference. It has no insert branch and changes only revised columns. It preserves access-time and decay updates; unchanged vectors are not compared or overwritten. Unsupported or non-finite SQL values fail closed. This uses the existing store transaction boundary rather than pretending two stores share a transaction.

The success, failure, visual fallback repair and text repair paths use this conditional write. A competing edit or deletion reports a skipped result. An unchanged derived payload does not count as changed, and a model confidence value does not increase source evidence confidence.

Review inputs contain only authorized retained source material from one record. Neighbor titles, relationship suggestions and previous generated descriptions are excluded from the ephemeral reviewer input until their dependencies can be enforced. Structural checks reject invented URLs, paths and qualified identifiers; they do not verify arbitrary natural-language assertions.

`raw_evidence.review_history` retains the previous derived text and structured fields, previous lifecycle, contract name and SHA-256 of the bounded retained source fields used by review. The digest is not a full source-file hash. History remains on disk but is withheld from inspector and MCP raw projections because the previous generated text may contain unauthenticated neighbor content, even on an unmerged record. A shared transport sanitizer removes review_history, and malformed JSON has no raw-text fallback. The previous-descriptions disclosure is deferred until each revision has independently authorized dependencies. History cannot become source evidence or reviewer context. At 32 entries or 512 KiB of history the update fails without replacing the row; no prior entry is silently dropped. This preserves historical data without adding a user-facing rollback command.

Production review checks current source permission, private mode and the policy generation before and after model work. Same-record visibility remains authoritative after restart. These checks do not make an awaited Lance transaction atomic with the synchronous policy gate; no such claim is made. Cancellation during inference can still consume native work until its provider returns, but the stale output is rejected.

The worker checks eligibility and queue depth before obtaining the shared embedder. Daily review releases model ownership between records and defers when another owner is active. Missing production embeddings stop rewriting rather than publishing descriptions with stale vectors. This conditional-write change alone does not implement durable overnight progress; [ADR 048](048-durable-memory-review-jobs.md) records that followup. No broad summary-quality gain is claimed.

## Alternatives

An unconditional upsert was rejected because it resurrects forgotten content. A read-check-write sequence was rejected because deletion can occur after the check. A lock alone was rejected because stale unconditional callers can still overwrite a newer row after acquiring it. The follow-up capture protocol combines a shared in-process writer gate with expected-row conditional updates; it is not a multi-process or cross-table transaction. Cross-memory synthesis was rejected until durable dependency-aware readers exist. Unlimited history was rejected for local storage growth; silently pruning history was rejected because it hides prior interpretations.

## Validation

Regression tests exercise actual temporary LanceDB stores for deletion, competing edits, nullable/list fields, provider-time deletion, retained history and no-op accounting. A fake provider toggles private mode and restores it before returning to exercise ABA. The source-grounding test rejects a URL appearing only in an earlier generated description. Three conditional-write tests and 51 memory-review tests passed in the real crate. The first run exposed a stack overflow from a flat SQL conjunction; a balanced predicate fixed it. The next run exposed Lance 4's empty-array literal planner error; a typed empty slice fixed it. Both regression cases now pass. The required vault-quality gate remains pending and no measured summary-quality gain is claimed.

The remaining assumption is that all later writers preserve source identity and that future cross-memory features add dependency-aware reads before generating persisted interpretations.

## Capture merge follow-up

Capture previously read a parent, awaited synthesis, then deleted and reinserted it. Even a correctly conditional maintenance update could be erased by that stale capture write. The Store now serializes its parent, chunk and verbatim mutation operations through one asynchronous writer admission gate. Public wrappers acquire it; private admitted helpers do not acquire it again. Model inference and embedding computation occur before admission. Full-table replacement remains an explicit unconditional API; call sites that read and derive changes must use a conditional API instead.

`replace_capture_if_unchanged` rereads and compares the expected parent after admission, invalidates its stale chunk and v5 data, then conditionally updates the original parent without an insert branch. A conflict changes neither parent nor children. The caller retains the incoming capture separately or recomputes against a fresh parent; no blanket consolidation suppression is required. Access time and decay stay independently maintained. The ordinary reopen backfill now uses an expected-row update so a concurrent review, capture or erasure wins.

Verbatim merges read the current entry under the same writer gate rather than restoring an earlier carried snapshot. Admission receives the actual original entry capture time. Expired or blocked carry is omitted; a combined entry retains the oldest carried capture time because the current schema cannot represent independent span ages. This may expire its newest span earlier, but does not renew old words after every merge. A parent forgotten before verbatim admission cannot acquire an orphan text entry.

The gate is shared by one Store instance in the existing single-instance app process. Atomic parent UPDATE prevents the delete/add parent-loss gap. Parent, children and verbatim remain separate Lance transactions: process-kill recovery, reader consistency across those tables and conditional reindex writers remain explicit release gates.

Normal live verbatim flushes also carry a privacy stamp through parent hydration and writer admission, checking the current parent, live policy, safety filter and original capture age inside the admitted write. A revoked/restored generation rejects the older flush. Tests cover this synthetic ABA and missing/expired parents. Capture may pass its earlier flush stamp to the same helper; admission does not retroactively attest work that began before that stamp.

A broader Store regression exposed legacy hydration fallbacks: the in-memory description/hash can differ from a physically empty stored column. Conditional plans now compare the hydrated current view to the caller's expected view under writer admission, then predicate on the actual stored Arrow values and update only caller-changed columns. The existing raw legacy reopen-backfill fixture now passes without materializing unrelated fallback fields. Each conditional plan adds one bounded parent read; this is a correctness cost, not a throughput claim.
