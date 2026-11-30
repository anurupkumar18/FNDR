# ADR 042: Shared admission for local inference

## Status

Accepted for implementation under Kunj's direct request on 2026-11-29 to improve FNDR's AI layer throughout the app. Team review is not recorded.

## Problem

Every cloned `InferenceEngine` shares a GGUF context and Apple client. A mutex protects each backend, but it does not distinguish a person waiting for an answer from queued background review. A timeout around an async caller also does not stop its blocking generation job.

MiniLM has a separate admission queue with foreground preference and bounded background starvation. Reuse that policy rather than adding another task runner or another copy of model weights.

## Decision

- Extract the existing admission mechanism into a crate-local reusable module. Embeddings retain the same priority, FIFO and four-foreground-to-one-waiting-background behavior.
- Each inference engine shares one admission gate per backend across clones. Apple and GGUF remain independent; an Apple failure releases its gate before requesting GGUF admission.
- Classify existing task labels at the common completion boundary. Answers, Screen Guide, search expansion/planning, requested cards and requested daily/meeting output are foreground. Capture extraction, snippets, review, suggestions, vision description and evaluation are background. Unknown labels default to background.
- Cancellation and existing deadlines remove a waiting admission ticket and wake other waiters. They also continue through the existing GGUF context wait and prefill/decode checks. One native decode remains non-preemptible.
- Apply the search caller's existing 600 ms budget to its native expansion job, preventing abandoned expansion from later consuming the shared context.
- Record queue and service duration as numeric runtime metrics by backend and priority. Prompt text, output text and capture identifiers are not metric labels.
- Remove universally masked trailing MiniLM tensor columns, with real-model numerical-parity and retrieval evidence. Other model contracts retain their tensor shapes. Tokenization, actual token positions, truncation, vector dimensions and index identity stay fixed.

## Alternatives

| Option | Decision |
| --- | --- |
| Keep mutex-only admission | Rejected: correctness does not provide foreground preference or remove abandoned jobs. |
| One gate shared by all backends | Rejected: independent Apple and GGUF work would block each other. |
| Parallel GGUF contexts | Rejected: extra memory and KV ownership complexity before queueing is measured. |
| Separate task runner for each feature | Rejected: duplicates scheduling policy and makes cancellation inconsistent. |
| New universal generation timeout | Deferred: existing per-feature quality and fallback budgets need measured calibration first. |
| Stream unchecked answer tokens | Deferred: final source verification remains the answer boundary. |

## Scope and verification

The shared inference path serves Search/Ask, capture and review, meetings, daily output and Screen Guide. Investigation also benefits from shared retrieval; its code-directed loop and source checks remain independent. Configured external agents and the isolated EmbeddingGemma 2 Files helper keep their existing transport and action policies.

Verify FIFO, foreground preference, bounded background starvation, cancelled-ticket removal, deadline expiry, permit release and backend isolation with deterministic tests. Verify real MiniLM parity and synthetic retrieval through the existing quality gates. Verify native contention with the installed Qwen weights, reporting the known dependency-level Metal shutdown assertion separately from the request's assertions.

No storage migration is introduced. The open measurement question is how much foreground p95 consists of admission wait, native inference and downstream evidence composition on a large vault.
