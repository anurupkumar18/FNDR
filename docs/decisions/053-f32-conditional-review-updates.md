# Conditional review writes preserve real Float32 vectors

A real Qwen review with real MiniLM vectors failed to persist after the ordinary native suite passed. Lance 4 rejected per-element `CAST(... AS FLOAT)` expressions inside SQL array literals. Earlier conditional-update fixtures changed text while leaving their vectors untouched, so they did not exercise this path.

`storage/lance_store/review_write.rs` now emits finite numeric literals inside Float32 arrays. Each f32 is widened exactly to f64 before decimal formatting: a short f32 display string can otherwise compare differently after SQL promotion. The existing scalar cast remains, and Lance coerces the entire literal list to the destination fixed-size Float32 field. Row comparison, writer admission and the no-insert conditional UPDATE are unchanged.

The real-Store regression changes both 384-component vectors, including negative, fractional and tiny exponential values; checks every stored component and the physical Arrow type; then rejects a stale writer and verifies the accepted vector remains unchanged. The three-case real-model review probe now persists all accepted descriptions and verifies source identity, retained source observations, prior descriptions and refreshed embedding contracts. The frozen no-source case remains skipped.

The probe compares retained source snapshots and persisted native identity. It does not compare incoming multiline OCR to compacted clean_text, which is a derived storage cache. Draft phrase labels and unsupported natural-language claims remain separate from storage-contract correctness; no human quality score is claimed.

Open: the source-excerpt representation and complete integrated regression run retain their own qualification gates.
