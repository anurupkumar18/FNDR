# Observed Files join evaluation

The previous Files adapter returned no results when an observation-time or app filter was present. The joined service fixture returned the matching current file when its path had a retained native observation at the requested time and app; it excluded an unobserved matching file, a different time or app, a blocked target, and a deleted parent.

On the frozen 42-file corpus and 20 labeled queries, the real FilesService and pinned EmbeddingGemma helper ranked the expected file first for 20/20 queries both before and after the observation join; joined top-five recall was 20/20. The test verified both model SHA-256 digests and asserted zero indexing failures. It created synthetic native observations for every expected path at the same timestamp and app; this is a favorable controlled association fixture, not a measurement of natural capture coverage. The test does not assert PDF page ranks, exercise stamped Tauri IPC, or prove historical file bytes, reading, or a screenshot-to-file association.

Commands, run from `src-tauri`:

```sh
CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=/Users/kunjrathod/FNDR/src-tauri/target cargo test --lib observed_path_join_uses_current_files_and_original_time_and_app -- --nocapture
FNDR_FILES_EVAL_ROOT='/Users/kunjrathod/Documents/Codex/2026-11-29/us/work/files-testbed' FNDR_FILES_EVAL_MODELS='/Users/kunjrathod/Library/Application Support/DigUp/Models' CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=/Users/kunjrathod/FNDR/src-tauri/target cargo test --lib real_helper_observed_join_preserves_frozen_file_ranks -- --ignored --nocapture
```

Both tests passed. The first used a stand-in indexing helper and words-only search; the second used the pinned real helper and models. The app-level capture and policy boundary still require an integrated test on the merged source.
