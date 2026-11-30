# FNDR AI fabric continuation qualification

Real-model testing found three failures that synthetic happy paths missed: Float32 conditional updates could not persist new vectors; overlapping source windows repeated physical lines in model input; native pixel ownership aborted at shutdown. This continuation fixes those paths and keeps remaining qualification limits explicit.

## Compared outcomes

| Change | Control | Candidate | Scope and cost |
|---|---|---|---|
| MiniLM trailing masked padding | 4.1161 ms query median | 1.1551 ms | Earlier runtime PR; 206 inputs, 366 paired short-query observations. Max component error 1.63e-7. Not whole-app latency. |
| Retrieval regression | Frozen current profiles on bd255d27 | Same ranks for all 122 queries across Search/Ask/retrieve | Three synthetic personas, same seeded profiles/time. MRR .9091/.6971/.9143; recall@5 1/.95/1. Candidate p50 was several milliseconds slower on this host. No new ranking gain claimed. |
| Native Files / observed-path joining | 20/20 top-one | 20/20 top-one before and after joining | Pinned DigUp EmbeddingGemma 2 GGUF + projector, 42 files, 46 vectors, zero indexing failures. Two code positives and three unrelated refusals. Synthetic observations, not natural-capture coverage. |
| Source text cleanup, frozen development | 7/17 facts, 2/8 order cases, 1/8 critical facts | 17/17, 8/8, 8/8 | Retained bytes 291→653; chrome removal 6/6→5/6. Ambiguous table/tab content intentionally retained. |
| Source text cleanup, frozen holdout | 11/19 facts, 3/8 order, 3/7 critical | 19/19, 8/8, 7/7 | Bytes 457→778; chrome removal 3/3→2/3. This measures source preservation, not generated description accuracy. |
| Real text owner | Reproducible Metal shutdown abort | Normal exit; eight reloads preserve output identity | Warm released RSS +128 KiB across cycles 2-7. Real active decode still yields at native boundaries. |
| Real pixel owner | Same parsed output, then SIGABRT | Same full parsed output SHA, exit 0 | Eight lexical and three shared reload probes; production clone/cancel/malformed/delete/reinstall/shutdown coverage. Loaded fixed-32k footprint remains about 5.3 GiB. Released RSS is not AI-ready residency. |
| Real conditional review | All three changed-vector writes rejected by Lance array parser | Three descriptions persist with current source, history and refreshed MiniLM vectors | Actual Qwen + actual MiniLM + disposable Store. Frozen no-source case remains skipped. No human quality score. |
| Canonical source windows | Duplicate source lines; one output asserted tests ran “multiple times” | Each physical source line once; same case describes the one test result | Paired same model/case/source, representation host_quotes_v2. Three real cases persist, contract failures 0. Draft forbidden term “failed” also occurs in source “0 failed”; it is reported as a fixture-label issue, not hidden or relabeled. |

The matched retrieval table is `2026-11-30-matched-retrieval.tsv`. Existing `2026-11-30-minilm-padding.tsv` records the earlier runtime experiment. Do not compare separately seeded November 29 and November 30 profiles as a ranking improvement. At the existing 0.25 diagnostic strong-match threshold, 13 of 24 negative queries remain not below that threshold, unchanged; this is an open usefulness problem, not a successful refusal score.

## Capture cost experiment

`2026-11-30-capture-cleanup-cost.tsv` contains 18 direct-model observations: three alternating paired rounds per input after warming both variants. Same model, prompt, sampler and 4,000-character cap were used. This is a direct extraction-method probe; complete capture routing and device energy were not measured.

- Editor pipe content: 39→92 characters, 427→446 prompt tokens; median prefill 54→53 ms, total 1,251→1,172 ms. One call in both arms; no general speedup claimed.
- Small browser table: 40→100 characters, 423→459 tokens; prefill 53→53 ms, total 786→978 ms. More retained evidence costs 192 ms in this case.
- Long table: formerly empty input and no direct call; now 5,306 source characters capped at 4,000, 3,456 tokens, median prefill 889 ms and total 2,036 ms, one call. The last source row is outside the cap. Model prose inferred an unsupported total count; it does not establish extraction accuracy.

The production capture boundary now adds neutral, bounded host observations from actual input text when model references are invalid. It does not promote generated image captions, wrapper text, guessed intent or inferred task state into source evidence. Exact cleanup labels retain existing browser-chrome tests. Native AX versus OCR selection, upstream truncation signaling and natural screenshot quality remain separate open work.

## Correctness and behavior

- Separate Files and memory owners remain authoritative. App/time joins use admitted native target observations; a path observation never proves historical bytes or that the user read a file. Current indexed passages are labeled accordingly, with namespace/revision stamps, open-time validation and incomplete-coverage disclosure.
- Ask carries bounded prior user intent for recognized follow-ups, retrieves fresh evidence and rejects stale/cancelled runs. Source statements are attributed; citation presence alone does not prove a generated interpretation. Three-topic follow-up retrieval improved 1/3→3/3 in a small synthetic check, not a broad answer-quality score.
- `clean_text` is a compacted derived cache and may contain generated text. Review and meeting evidence resolve retained host source observations or explicitly permitted original verbatim. Updates revalidate the source and current privacy generation, preserve original source/history and fail closed on stale writers.
- Durable review jobs scan bounded batches, retry/quarantine safely, and publish conditionally. Manual repair no longer hydrates the whole table or skips relocated rows. Idle review is admitted only on current resource readings and yields to foreground activity; reservations survive cancellation. This is not a hard energy/native-compute cap.
- Erasure prunes source-linked activity and clears uncertain shared legacy projections conservatively. Graph reads rebuild supported Memory/URL/Session associations from current admitted unmerged parents and retract caches/details before repaint on privacy changes. Unverified legacy project/concept/decision edges are withheld. This sacrifices unsupported graph coverage; it is not a claim that all prior graph functionality is preserved.
- Meeting deltas require source-specific timing and exact quotes. Calendar occurrence end is a cutoff, not proof of attendance. Dated rows take priority; remaining slots can show neutral, current-origin-authorized related quotes under “capture time unverified,” within the same 32-parent retrieval and six-row total budget. Relevance comes from the quote, not an inherited title. Merged observations without exact quote-time binding cannot become dated changes or completed work.
- Text and pixel model state is owned and dropped on its worker thread, with bounded queues and explicit shutdown. Qwen 2B bootstrap assets now pin the coherent official main/projector pair. Existing text-only installs remain usable; image support is an explicit optional addition with honest missing-byte progress. Owner models/profile were not changed.

## Original source policy identity

A later source audit found that both historical and nominally current quotes can be inherited while a merged row takes a newer app/title/URL. Current-only selection alone was insufficient. New captures bind the current source SHA to its original native app, bundle, title and URL before mixing metadata; cross-app/bundle story merges are refused. A surviving current envelope keeps the binding of the exact input that supplied it. No original identity is fabricated for unknown legacy merged sources. Quote consumers recheck both current parent and original source policy; config-free consumers require original identity to match the parent. Old IDs cannot substitute a survivor's newer quote.

History is retained on disk but is not reused as source evidence without its own original policy identity. Unknown merged sources cannot bypass refusal through verbatim. Review checkpoint v5 includes original identity in the digest. Ordinary origin fixture costs 184 serialized bytes; byte caps are app/bundle 1,024 each, title 4,096 and URL 8,192. Oversized origin bindings are not persisted or silently truncated.

The complete debug inspector refuses merged/history records, including currently bound ones: a current binding cannot authenticate older generated fields, raw historical quotes or prior descriptions. Fresh graph projections omit these parents with incomplete coverage. Unmerged positives remain available. Prior generated descriptions can contain a blocked neighbor even on an unmerged row. All inspector representations and MCP include_raw therefore share review_history redaction; malformed/non-object JSON has no raw fallback. Current fields remain available, stored history is preserved, and the unsupported Previous descriptions UI was removed. Existing legacy generated fields in other old surfaces still need a broader visibility/migration decision; this does not close C04.

## Final integrated development checks

At functional source commit `39dc3756`, `cargo test --locked` exits 0: **2,511 passed across 28 test-result targets, 49 ignored**, including 2,377 library passes and 45 library ignores. The native main check and frozen capture replay exit 0. The range fixture initially failed because its timestamp moved while its start/end bounds did not; the test-only correction preserves all inclusive boundary assertions and the failed run is retained.

Frontend: **1,100 passed in 141 files**, TypeScript and production build pass; **26 browser journeys** pass in light/dark installed-Chrome profiles. Scripts: **216 pass** with pinned Python 3.12 requirements. Rust warnings and the existing frontend chunk-size warning remain. Browser journeys use the preview/mock IPC surface, not a packaged native permission/lifecycle proof. Hosted frontend CI exposed a one-millisecond expiry-test race; a scoped Date.now mock preserves the exact 300,000-ms assertion while keeping async timers real. The full frontend suite passes after that test-only fix.

A final real Qwen plus real MiniLM review after origin enforcement again persists three cases, skips the source-unavailable case, reports zero storage/source/history/vector contract failures and exits 0. The one draft phrase-label issue remains explicit. Real Files/helper qualification is unchanged: 42 files, 46 vectors, zero indexing failures and 20/20 first-place results; joined observed-path rank parity and wrong-app/date refusals pass in the native fixture.

## Release boundary

All changes remain Draft and unmerged. The complete 28-task workflow manifest remains open: implementation and focused proofs do not close packaged-native permissions, exact historical observation binding, full AX/OCR capture, supported-claim usefulness, real meeting association, overnight energy, minimum 8 GiB hardware, VoiceOver, update/rollback/notarization or long-session qualification. Private captures, credentials and weights are excluded. The installed app is unchanged.

The context-sized pixel KV experiment is separate and has not changed production's fixed context; its own parity/capacity/resource and owner-reuse gates must pass before adoption. Comparative Rune frame/first-token/token throughput remains unmeasured; the prior reverse-engineering report supports architectural observations only.
