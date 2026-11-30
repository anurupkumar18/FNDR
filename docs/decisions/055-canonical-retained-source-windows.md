# ADR 055: Normalize overlapping retained source windows

Status: implemented; 72 memory-review tests and paired synthetic real-model contract checks passed.
Date: 2026-11-30.
Decision authority: delegated engineering choices with peer review.

One captured `cargo test` run appeared repeatedly in review input because adjacent retained quote windows were concatenated independently. The real-model output described multiple runs. This was a defect in canonical source assembly, even though source quotes were individually exact and the storage contract passed.

## Decision

[quote_at](../../src-tauri/src/inference/extraction_evidence.rs) retains a selected line plus adjacent context so speakers, negations and qualifiers are not removed. Its anchor is one-based; a window begins at `anchor.saturating_sub(2) + 1` and contains at most three physical lines. The source SHA identifies the bounded extraction text, not original file bytes or an event identity.

[The canonical source resolver](../../src-tauri/src/memory_review/source.rs) reconstructs exact physical lines keyed by selected snapshot SHA and original line position. It preserves trailing blank context with newline splitting, merges only overlapping or adjacent windows within that snapshot, and emits each physical line once. Equal wording at different positions or in different snapshots remains distinct. Current-before-history ordering and same-hash supersession remain unchanged; an empty current snapshot cannot revive older same-hash statements.

All retained windows are validated before budget selection. Invalid anchors, windows beyond the 4,000-line bound, conflicting text at the same position and contradictory inferred end-of-source boundaries fail closed. A short window ending at its anchor establishes the source end; later same-hash lines would imply missing adjacent context and are rejected. No conflict is resolved by choosing the newer or more convenient wording.

Components remain in original line order, with gaps and separate snapshots separated. The resolver includes complete components under the existing 4,000-character budget and stops before the first later component that cannot fit. It never clips a qualifier or skips to cheaper later excerpts. A first component larger than the budget is an error, not permission to fall back to other text.

The digest covers `host_quotes_v2`, ordered source SHA/ranges/physical lines, and the original statement references supplying those components. The durable review pipeline becomes `retained_source_review_v4`, so earlier checkpoints cannot suppress processing under the changed input representation. Stored extraction evidence stays version 1; previous review history is retained. Verbatim-source selection, prompts, parsers, model selection and embedding composition are unchanged.

## Paired observed example

The frozen `review-draft-001` source contains one three-line terminal result. The v1 canonical input expanded it to seven nonblank lines in overlapping groups:

```text
$ cargo test
running 12 tests
test result: ok. 12 passed; 0 failed

running 12 tests
test result: ok. 12 passed; 0 failed

$ cargo test
running 12 tests
```

The v2 canonical input is the original sequence once:

```text
$ cargo test
running 12 tests
test result: ok. 12 passed; 0 failed
```

With the same real Qwen review example, v1 described running the command “multiple times”; v2 described one run executing 12 tests with 12 passed and 0 failed. The `h-003` JSON-parser case also stopped repeating overlapping `try`/`catch` lines. `h-001` release-build input and output remained unchanged. These are observed paired examples, not a broad accuracy score or proof that repeated observations always mean repeated actions.

## Validation and limits

`src-tauri/examples/review_real_qualification.rs` uses committed synthetic fixtures and a disposable Store, real Qwen text inference and real MiniLM embeddings. Both paired runs accepted three source-backed cases, skipped frozen no-source case `g-047`, and reported zero source/history/vector contract failures. The normal model shutdown path completed. The Float32 persistence prerequisite is documented in [ADR 053](053-f32-conditional-review-updates.md).

The 72-test memory-review suite includes actual finalized cargo-source windows, overlap conflicts, terminal blanks, qualifiers, distinct positions/snapshots, same-hash supersession, source bounds, whole-component budgeting and pipeline-version migration. This removes artificial repetition in input construction; it does not turn generated prose into verified evidence.

Raw paired qualification logs are retained outside the repository as `work/real-review-source-v1.log` (SHA-256 `59208bda0982f10fd31bcab6139f84e5617e02283c648afa4602a57f694fa050`) and `work/real-review-source-v2.log` (`9294f2e005e7faac8a38a316eb7bc5a449f3391abeef4a6b8d084d7107a524ac`). Draft phrase checks reported one issue in each run: v1 lacked literal “12 passed” despite saying “12 tests passing”; v2 included “failed” in the source-backed “0 failed.” Neither substring finding is a factual-error score. The probe explicitly reports `human_quality_scored=false`.

Open: repeated captures, counts, completion states and natural-language interpretations still need their own source-aware quality evaluation; line deduplication alone cannot verify them.
