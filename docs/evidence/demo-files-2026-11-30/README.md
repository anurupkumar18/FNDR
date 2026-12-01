# Installed-helper Files check

Five frozen synthetic documents and five queries were declared before testing. The gate is recall at one and five equal to 1.0. The installed Files helper and existing DigUp EmbeddingGemma 2 weights indexed five documents with zero failures and returned all five expected files first; MRR was 1.0. The evaluator also passed both built-in code positives and refused all three unrelated code negatives.

The first invocation used a relative corpus path and failed after enumerating zero files. The successful rerun used absolute paths with unchanged fixtures, queries and thresholds. This is a native evaluator check, not proof that the replacement application UI completed indexing.

`src-tauri/examples/files_eval.rs` accepts an absolute corpus directory, installed model directory and a JSON query file. Convert `queries.tsv` to the evaluator's `{thresholds: {recall_at_1: 1.0, recall_at_5: 1.0}, queries: [{query, expect}]}` input in a disposable location, then run the evaluator against `corpus/`. No weights or owner captures are included.
