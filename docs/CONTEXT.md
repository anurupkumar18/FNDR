# FNDR — shared context for agents

Use this file with **`AGENTS.md`** and the portable skills under `.agent-skills/portable-engineering/`.

## What FNDR is

A macOS Tauri application that builds a **searchable local memory** from screen context, meetings, tasks, downloads, and related signals. See `README.md` for product areas and user-facing capabilities.

Full documentation index (architecture, decisions, product notes, agent defaults): **`docs/README.md`**.

## Engineering vocabulary

- **FNDR Review**: one foreground destination for Day, Week, and Month. Day reuses the daily summary generator; Week and Month reuse the local Wrapped aggregator. Pickers offer only periods containing currently permitted captured activity. Every result returns to the same period selector. Legacy `dailySummary` and `wrapped` panel keys both route here.

- **Investigation** (`investigate`): one run of a bounded loop over the person's own memories for a request about a piece of work, inside Search & Ask. Code picks each step from what the last one found (search, widen, follow the work thread, probe, follow stored links, read to-dos, check); no model plans or writes. A run only reads. See ADR 041.
- **Case file** (`investigate::CaseFile`): what an investigation returns: what happened, decisions, next steps on record, steps a later memory records as done (shown with that clause), problems and places, each line citing its memory. Composed from stored fields, never reworded, and not persisted.

- **Memory record** (`MemoryRecord`): persisted unit of captured context stored and indexed for search. This is the **parent** in the parent-child RAG model, holding compacted text, insight fields, metadata, and bounded source statements when available. Normal storage compaction clears raw OCR text; the optional **verbatim text** (ADR 036, `memory_verbatim_v1`, off by default) keeps the cleaned page text per memory for consumers that need an exact value, and is never searched or ranked.
- **Work identity** (`MemoryRecord.project`): an explicit, source-supported name for a piece of work such as an assignment, course, meeting, or software project. It groups Resume threads and work sets. `session_key` names the app-specific capture context; a short-time similarity link is weaker than shared work identity. See ADR 031.
- **Named thread** (`resume::work_names`): windows in different apps whose titles share a name, joined into one Resume thread when threads are read. Nothing is stored and no model is read; an explicit work identity outranks a name. Its key is `work:<name>` and is the same for every surface. See the ADR 031 addendum.
- **Source statement**: an exact quote resolved by Rust from a model-selected line and its adjacent lines in the bounded extraction input. Its snapshot hash and line identify where it appeared; they do not establish speaker ownership, pending status, truth, or permission to act. New text extractions retain these observations in `raw_evidence.source_evidence` instead of generating canonical intent or tasks. Generated descriptive context remains unverified.
- **Memory chunk** (`MemoryChunkRecord`, to be added by Subagent 7): an overlapping text window derived from a parent `MemoryRecord`, carrying its own embedding and a `parent_id` foreign key. Used by the chunk-first retrieval path for higher-precision vector search. See ADR 008.
- **Embedding document** (`MemoryEmbeddingDocument`): the canonical in-memory retrieval document used to derive primary/search text, snippet text, support text, chunk text, visual semantic text, and graph-node text before vectors are written. Its provenance is stored additively under `raw_evidence.embedding_manifest`. See ADR 010.
- **Memory card**: UI-facing presentation of a search hit / browse item.
- **Memory Vault**: full-screen browse surface for all memories, the global insight graph (Louvain-clustered layout), and per-project graph scopes (`src/domains/memory-vault/MemoryCardsPanel` + sidebar entry).
- **Capture pipeline**: screen → OCR / text extraction → chunking → embedding → storage.
- **Hybrid search**: vector + keyword retrieval with reranking as implemented in Rust.
- **Privacy generation**: session-scoped monotonic policy state used to invalidate in-flight evidence consumers across block/restore, private-mode and destructive data changes. A final publication gate complements current source authorization; pending erasures deny admission, and abandoned erasures fail closed until restart. It is not a persistent permission grant. See ADR 043.
- **Model admission**: one shared scheduling policy for local embeddings and text inference, with independent queues per resident backend. Foreground requests pass queued background work, FIFO is preserved within each class, and a waiting background request runs after four foreground admissions. Existing cancellation/deadlines remove queued work; an active native decode is not preemptible. See ADR 042.
- **Files search**: optional local file finding in explicitly chosen folders. Its SQLite/FTS5 stores, 768-dimensional EmbeddingGemma 2 vectors, settings, indexing worker, and model helper are independent of screen memory. Available from onboarding, Settings, Quick Find, the notch, and Search. Debug builds enable it with empty roots; release builds require opt-in. See ADR 039.
- **Parent-child RAG**: retrieval pattern where child chunks are searched first for precision, then matched chunks' parent records are fetched for full-context card synthesis. Governed by ADR 008.
- **Sidecar**: Python helpers under `src-tauri/sidecars/` for transcription, agent, graph, TTS, etc.
- **Status events**: backend → renderer push channels (`capture://status`, `privacy://alerts`, `meeting://status`, `proactive_suggestion`, model-download events). Always-on UI state subscribes via `useTauriEvent` after one initial fetch instead of polling. See ADR 011.
- **Activity trace**: a bounded, in-memory sequence of observed workflow steps shown beside the operation it explains. Each step names its actor, status, time, and evidence origin; traces never contain captured content, raw logs, or model chain-of-thought, never predict future stages, and are not persisted. See ADR 021.
- **Memory Journey**: a debug-build-only, explicitly armed evidence bundle that correlates one capture attempt through the real capture, extraction, embedding, storage, retrieval, and presentation paths. Unlike a normal activity trace it may persist raw local artifacts under the bounded developer contract in `docs/product/memory-journey.md`; it never enters Memory, model context, analytics, or automatic upload.
- **Live journey**: a Memory Journey whose one-shot arm is consumed by a real capture attempt. Its manifest contains only stages actually observed during that attempt.
- **Reconstructed journey**: a Memory Journey assembled from one explicitly selected persisted memory. It records persisted evidence and labels every non-reconstructable stage `unavailable` rather than implying it ran.
- **Approved gold case**: a public, synthetic, or sanitized journey whose expected facts, forbidden claims, relevant IDs, and quality labels have been reviewed and approved by a person. A model-generated draft is not gold.
- **Human usefulness**: the separately scored ability of a memory to be understandable, faithful, recoverable, and findable for a person; it is not inferred from retrieval metrics alone.
- **Agent grounding**: the separately scored ability of an agent to recover required facts with complete evidence, precise citations, stable provenance, and correct refusal of unsupported claims.
- **Delegation draft**: a local, reviewable proposal to send a bounded task to a configured peer agent. It lists the destination, task text, output goal, and explicitly attached current memory sources before network egress; it is not an A2A task yet.
- **Peer task**: the durable local record of one A2A task after the peer returns its own task ID. Its status, messages and artifacts remain untrusted external evidence, and it grants no FNDR action or memory-write permission. See ADR 025.
- **Agent page**: the chat with Hermes, an open-source agent FNDR runs as a pinned child process. It answers only: its tools are a planning list and FNDR's read-only memory search. Not the same thing as the MCP `agent.*` tools, which are a model-free runner for outside agents. See `docs/agent.md`.
- **Notch Do**: voice-driven computer use from the notch. A Codex turn on the person's ChatGPT plan plans the request; FNDR decides every action in code (`operator/policy.rs`) as runs, asks first, or never. See ADR 022 and ADR 024.
- **Screen Guide**: FNDR's opt-in, read-only assistant for asking about the current main display or explicitly locating a named local file. A guide turn uses on-device transcription and local speech, and is not written to memory. Screen questions may use ephemeral pixels and an OCR-grounded point cue; file questions use scoped metadata only. See ADR 014.
- **Ephemeral display capture**: a screen image held only in process memory for one explicit Screen Guide request. It never becomes a screenshot file or `MemoryRecord` attachment.
- **Point cue**: an optional, non-interactive overlay marker at the normalized center of a text line Apple Vision actually observed. It explains where to look; it does not click or control another app.
- **Scoped file lookup**: an explicit filename-only macOS metadata query limited to Documents, Desktop, and Downloads. It never reads or opens a match, scans the full home directory, or persists its query/results.
- **Notch status item**: FNDR's OS-managed menu-bar presence beside the notch. It exposes only fixed Screen Guide phases and never user questions, filenames, paths, screen text, answers, or detailed errors.
- **Companion API**: the existing local-network API for FNDR's iPhone and Watch clients. Do not use “Companion” as the product or code name for Screen Guide.
- **Document path**: POSIX path decoded from a native app’s Accessibility `AXDocument` `file://` URL; used as the reopen file target ahead of LLM `files_touched`. Browsers keep http(s) URLs only.
- **Reopen specific share**: vault-health aggregate of memories whose stored `reopen_kind` is `browser_url`, `file_path`, or `app_deep_link` (a page, file, or deep link target, not app-only).
- **Reopen outcome**: typed result of one reopen attempt (`Opened`, `Missing`, `AppOnly`, and the rest of `ReopenOutcome`); session counters in Engine diagnostics only, reset when the app quits.

- **Memory review history**: prior derived descriptions and structured outputs retained beside the source in `raw_evidence.review_history`. It is inspectable through the memory inspector, never source evidence. Conditional updates preserve intervening edits and deletions; see ADR 046.

## Default quality bar

Prefer small diffs, tests at stable boundaries, and evidence-backed debugging — see `AGENTS.md` and the `diagnose` / `tdd` skills.
