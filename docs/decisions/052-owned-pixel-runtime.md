# ADR 052: Owned pixel runtime and matched model bundle

Status: implementation accepted under delegated engineering authority; team review not recorded.

The production pixel API returned two identical parsed results and then aborted during process teardown. The baseline retained 5,321,088 KiB RSS after its shutdown call; an owned-thread candidate returned the same parsed output and exited normally with 93,792 KiB remaining. This is RSS after explicit native-model teardown, not AI-ready steady-state memory.

## Decision

Keep model, chat template, llama context and MTMD projector on one native owner thread. Request bitmap/chunks drop before the projector, both contexts drop before the model, and the shared backend outlives those allocations. No borrowed native pointer crosses a thread, no model is leaked, and no unsafe reclamation or process-exit bypass is used.

The owner queue holds one pending request. At most two blocking callers are admitted, and their permits remain inside their jobs after an async waiter disappears. Cancellation checks surround bitmap construction, tokenization, MTMD evaluation and every decode boundary. MTMD evaluation is one synchronous call in the pinned binding; this is cooperative cancellation, not a hard timeout.

Orderly global shutdown closes both text and pixel registries before joining either. Loading owners register before allocating native state. Targeted model removal closes matching retained clones before clearing the cached owner, joins outside the cache lock, and holds a deletion guard through file removal. The guard blocks reinitialization until that operation ends; it does not permanently close the global registry. Download and removal share one exclusive file-operation admission. Canonical Qwen removal also removes its digest-matching catalog Q8 projector and partial downloads; custom/legacy projectors and companions used by another installed catalog main remain.

Keep context 32768, batch 512, microbatch 256, GPU projector, repetition penalty 1.05, greedy sampling, VISION_SYSTEM, user prompt, JSON parser and the 768-token output cap unchanged. Context sizing is a separate experiment.

## Bundle and existing installations

Use the official Qwen/Qwen3-VL-2B-Instruct-GGUF revision 52d6c8ffea26cc873ac5ad116f8631268d7eb503. The Q4_K_M main is 1,107,409,952 bytes and Q8_0 projector is 445,053,216 bytes. Both downloads pin their SHA-256. The previous projector bootstrap downloaded a 4B artifact which the 2B-only resolver could not use; the text bootstrap also selected an unsupported Llama model.

An existing main-only installation remains a usable text model. Pixel readiness is separate and the existing settings surface offers an explicit image-support download. No onboarding reset, automatic download or text-engine reload is required. New explicit installs fetch the complete bundle and report 1,552,463,168 progress bytes. Adding image support to a verified main reports only the missing 445,053,216-byte projector: 0-99.9% during transfer/verification, then 100% after the main is rechecked. Already verified files contribute zero bytes to that operation. A file changed after preflight causes a retry error rather than silently changing totals. Disk preflight credits verified files already installed. Supported F16 projectors and historical 2B filename spellings remain recognized. Catalog/status polling checks presence only; hashing runs in blocking jobs during explicit install/removal, and cancellation retains admission until those jobs finish.

The old 3.5 GB estimate and 8 GB claim were unsupported by the fixed 32k context. The isolated pixel process peaked near 5.5 decimal GB; catalog planning metadata is 6 GB and does not qualify concurrent text/pixel operation on an 8 GB machine.

## Evidence

[Machine-readable results](../evidence/052-pixel-ownership.json) and `src-tauri/examples/pixel_lifetime_probe.rs` preserve the experiment. Only generated pixels and explicit assets were used; installed application data was not modified.

- Lexical proof: eight owned reloads, four image requests each; three shared-backend reloads, four requests each; malformed image rejection and post-evaluation early drops. Every process exited normally and eight-token output hashes matched.
- Public API baseline: two full parsed outputs, SHA 5c8a16dc5f92105e7b067dc92422df3850116f015bf6ff5a9b08f0b589748327, then SIGABRT (-6).
- Initial owner candidate: identical full parsed output twice and exit 0. Native fixture passed three reloads, cancellation after dispatch, invalid image handling, closed-clone rejection, initialization shutdown and rejection after global close.
- Final owner checks: pixel units 21 passed; catalog 18 passed; downloader/preflight 8 passed; text inference units 37 passed; main binary check passed. The real native fixture passed targeted deletion, retained-clone rejection, missing-file failure, reinstall, and global close during initialization. Two full public API outputs still matched the baseline and exited 0, with 93,280 KiB after teardown.
- Canonical bundle removal follow-up: 9 onboarding/removal/preflight tests passed and main binary check passed, including preservation of custom/legacy and shared companions. Operation-progress follow-up passed 10 onboarding tests and main check, including projector-only progress with an installed main.

## Rejected alternatives

Keep the static leaked model: leaves native allocations alive through Metal teardown. Reclaim it with unsafe casts or bypass shutdown: hides the ownership defect. Reduce context in the ownership patch: mixes behavior and resource hypotheses. Require the projector before text inference or force a reinstall: breaks existing main-only installations. Assume file presence proves integrity: downloads verify digests, while fast capability checks report presence only.

The fixed synthetic image contains two rectangles, while the preserved model output reports three shapes. These tests prove ownership and behavioral parity, not vision accuracy, long-run RSS plateau, packaged-app lifecycle or small-memory-host suitability.
