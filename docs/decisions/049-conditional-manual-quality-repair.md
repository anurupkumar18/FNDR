# Manual repairs share source and history contracts

Two legacy repair commands rewrote a full-table snapshot after editing a selected range. Capture, review or deletion between the initial read and replacement could lose newer descriptions, erase newly captured rows or restore forgotten content. Context repair also copied neighboring generated descriptions without tracking those dependencies and changed embedding text without refreshing its vectors.

Both commands now share one range repair path. It streams one query view of the requested range, hydrates at most 64 records per batch, synchronizes committed derivatives one batch at a time, admits currently permitted non-leaf sources, derives only this record's context/insights, refreshes primary/snippet vectors and their manifest, retains the previous interpretation through the shared history helper, and conditionally updates only the expected existing row. A stale or deleted row wins over repair. Failed vector refresh discards the candidate. Dry runs do not write; previews are bounded to80. A single scanner avoids offset drift when its own updates relocate rows; each write still checks the current row and may reject a concurrent edit or deletion. Changed counts reflect accepted updates (or dry-run candidates), and source history capacity errors preserve the original row.

Vague context falls back to retained text from the same record. Adjacency, earlier generated intent and unverified decision tags cannot create a new source assertion. This is a preservation repair, not a claim that copied OCR is an improved model interpretation.

Recent-quality diagnostics now omit currently hidden rows before projecting their descriptions and check their policy generation before returning. Repair reports also reject a superseded policy generation. No new UI or source collection is introduced by these existing commands.

Validation: eight native quality tests passed against disposable real Lance stores. Added regressions cover stale/newer descriptions, deletion without recreation, Private Mode revoke/restore, retained prior interpretation and refusal to copy neighboring/inferred material. Main background review, capture and source readers retain their own independent gates.

Open: range repair is not a multi-row transaction, and current policy checks cannot make an awaited database commit atomic with a later preference change. Packaged diagnostics, full-range quality comparison, migration rollback and all other reindex writers still need their separate qualification.
