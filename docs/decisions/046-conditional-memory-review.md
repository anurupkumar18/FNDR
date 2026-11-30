# ADR 046: Preserve source edits and prior memory interpretations

Status: implemented; focused tests passed, vault-quality gate pending.
Date: 2026-11-30.
Decision authority: Kunj delegated the engineering decision. Team review not recorded.

## Problem

Memory review awaited inference and then used merge_insert. A deleted row could be inserted again, and a new extraction could be overwritten by a stale review. Generated descriptions also appeared in their own structural-grounding reference, so an invented URL could validate itself on the next review.

## Decision

`storage/lance_store/review_write.rs` performs one conditional Lance UPDATE against the persisted fields observed before inference. It has no insert branch and changes only revised columns. It preserves access-time and decay updates; unchanged vectors are not compared or overwritten. Unsupported or non-finite SQL values fail closed. This uses the existing store transaction boundary rather than pretending two stores share a transaction.

The success, failure, visual fallback repair and text repair paths use this conditional write. A competing edit or deletion reports a skipped result. An unchanged derived payload does not count as changed, and a model confidence value does not increase source evidence confidence.

Review inputs contain only one source record. Neighbor titles and relationship suggestions are disabled until readers enforce their dependencies. Previous generated descriptions remain advisory inputs to the existing model prompt but do not ground structural tokens. Structural checks reject invented URLs, paths and qualified identifiers; they do not verify arbitrary natural-language assertions.

`raw_evidence.review_history` retains the previous derived text and structured fields, previous lifecycle, contract name and SHA-256 of the bounded retained source fields used by review. The digest is not a full source-file hash. The existing memory inspector exposes this JSON. History cannot become source evidence or reviewer context. At 32 entries or 512 KiB of history the update fails without replacing the row; no prior entry is silently dropped. This is inspectable history, not a user-facing rollback command.

Production review checks current source permission, private mode and the policy generation before and after model work. Same-record visibility remains authoritative after restart. These checks do not make an awaited Lance transaction atomic with the synchronous policy gate; no such claim is made. Cancellation during inference can still consume native work until its provider returns, but the stale output is rejected.

The worker checks eligibility and queue depth before obtaining the shared embedder. Daily review releases model ownership between records and defers when another owner is active. Missing production embeddings stop rewriting rather than publishing descriptions with stale vectors. This does not implement durable overnight progress or prove summary quality increased.

## Alternatives

An unconditional upsert was rejected because it resurrects forgotten content. A read-check-write sequence was rejected because deletion can occur after the check. A new global storage lock was rejected because it would not cover unrelated writers or store processes. Cross-memory synthesis was rejected until durable dependency-aware readers exist. Unlimited history was rejected for local storage growth; silently pruning history was rejected because it hides prior interpretations.

## Validation

Regression tests exercise actual temporary LanceDB stores for deletion, competing edits, nullable/list fields, provider-time deletion, retained history and no-op accounting. A fake provider toggles private mode and restores it before returning to exercise ABA. The source-grounding test rejects a URL appearing only in an earlier generated description. Three conditional-write tests and 51 memory-review tests passed in the real crate. The first run exposed a stack overflow from a flat SQL conjunction; a balanced predicate fixed it. The next run exposed Lance 4's empty-array literal planner error; a typed empty slice fixed it. Both regression cases now pass. The required vault-quality gate remains pending and no measured summary-quality gain is claimed.

The remaining assumption is that all later writers preserve source identity and that future cross-memory features add dependency-aware reads before generating persisted interpretations.
