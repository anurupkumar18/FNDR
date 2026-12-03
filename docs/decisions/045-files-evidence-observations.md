# ADR 045: Keep Files evidence with its source index

Status: foundation implemented; packaged and federated qualification pending.
Date: 2026-11-30.
Decision authority: delegated by Kunj; engineering review by Astra.

## Problem

Files segment IDs are SQLite row IDs. A rebuilt index can reuse one for different text at the same path, so a saved passage reference can otherwise open unrelated content. A modification time and size are useful change hints but do not prove what a path-based reader parsed.

## Decision

The Files index owns a random namespace per index and a random resource UUID per row. Existing rows get IDs during the transactional schema migration; their missing revisions remain unknown. A known same-path inode or device replacement receives a new resource UUID. An unverified move receives a new ID because inode reuse alone cannot establish identity. Copies never join by hash. Unsupported future schema versions are refused before database pragmas.

Each stable indexing batch commits its segments and observation together. Source metadata is checked before and after acquisition; a detected change rolls back the batch and queues a retry. Extracted-text digests cover ordered UTF-8 segment strings with unsigned 64-bit big-endian length prefixes. They do not identify source bytes. Image-only batches carry an observation UUID without a content hash. Partial document and PDF batches are separate observations. Previously indexed segments are deleted on change, so the old full source revision is unavailable.

Passage resolution checks namespace, resource, observation, revision and segment anchor in one database read, with current source and policy checks. A missing legacy observation or a stale reference fails closed. Media previews and search results carry a session policy stamp and are invalidated on policy changes. The source store remains authoritative for content and permission; no master evidence database is introduced.

The vector index records its expected Files embedding contract only after a compatible helper starts on an empty index. A legacy or incompatible contract keeps lexical rows searchable and requires a rebuild before semantic scoring. Helper version and dimension are checked, but this is not independent attestation of the runtime model bytes. Model downloads and imports verify pinned hashes; later local replacement remains a qualification limit.

## Alternatives and limits

Reusing path, inode or SQLite row IDs was rejected because they can be reused. Retaining full historical documents was rejected because it changes storage and consent. Hashing a separate read was rejected as proof of the bytes parsed by external readers. Pre/post metadata detects ordinary concurrent changes but cannot prove absence of a mutate-and-restore race. A matching extracted digest proves only equality of the declared batch text, not truth, ownership or the full original document. A current page or line can change even while a stored observation remains meaningful; reopening the current file is not an exact historical replay. Quick Look and other external applications check current permission at launch, but content already opened outside FNDR cannot be reliably retracted.

The remaining question is whether a bounded, ephemeral snapshot can provide byte-bound parsing for every supported reader without unacceptable indexing or storage cost.
