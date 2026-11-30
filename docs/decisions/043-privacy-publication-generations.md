# ADR 043: Fence publication across privacy changes

Status: implemented foundation; Ask and Files integration separately gated.
Date: 2026-11-30.
Decision authority: Kunj delegated implementation choices for the evidence and conversational recall work. Team review not recorded.

## Problem

A block followed by restoration can leave a policy fingerprint unchanged while an answer still holds data from before revocation. A final check followed by asynchronous publication also has a race. `set_blocklist` previously changed live configuration before saving, so a failed save could silently change the running policy.

## Decision

`privacy/policy.rs` owns one random session ID, monotonic generation and short publication gate per AppState. A run snapshots before reading inputs, registers its shared native cancellation flag, and reauthorizes its dependencies before final `publish_if_current` admission. Every effective blocklist, verbatim, retention-setting or private-mode transition invalidates existing runs, including restoration. This does not replace per-source authorization or source revisions.

Configuration writers reuse the existing config write lock to serialize clone, persist and commit. Persistence occurs outside the publication gate. The brief in-memory commit takes the policy gate in config-then-policy lock order. A failed save changes neither live config nor generation. Publication callbacks must not acquire config locks, read sources, await or perform blocking I/O.

Destructive user erasure, import Forget, meeting deletion and periodic retention hold a pending-operation fence, not a mutex, during I/O. Admission and publication are refused until every pending operation finishes. Explicit finish handles ordinary success and failure, invalidating any previous generation. An abandoned guard fails closed for the process lifetime because cancellation of an await does not prove underlying storage work stopped. Restart is the recovery boundary; this restriction affects consumers of this policy API, not unrelated local UI.

`privacy-policy-changed` carries a session and generation without source names or content. The renderer subscribes before requesting work, ignores older events, rejects stale stamped replies and retracts dependent visible content upon invalidation. Backend publication admission is ordered with commits; asynchronous transport and human perception are not atomic. This foundation does not claim instantaneous native decode cancellation or zero renderer delivery delay.

## Scope and alternatives

Fingerprint equality was rejected because it cannot detect revoke/restore. Attaching generation to statistics cache invalidation was rejected because ordinary captures would cancel every answer. Holding the publication lock over file or database I/O was rejected because it blocks revocation. Dropping an erasure guard and reopening admission was rejected because the I/O may still be running.

The generation is ephemeral. Persisted derivatives must resolve current permissions and dependency revisions after restart; a stored generation is not durable permission. Files owns its independent settings/Forget hooks. Calendar opt-in changes and future dependency stores must join this boundary when their answers use the shared contract. Existing consumers that do not use the policy API are not retroactively certified by this foundation.

## Validation

The policy state machine passed six native Rust tests for ABA, cancellation, pending overlap, abandoned-owner failure, session isolation and publication ordering. Seven focused privacy tests passed, including failed-save atomicity and persistence outside the publication gate; seven capture-persistence/private-resume tests passed. The same state-machine tests ran both standalone and through the real crate. Existing compiler warnings remain. Integrated Ask/Files event handling and packaged native flows require their own tests before the user-facing outcome is closed.

The remaining assumption is that every new result consumer routes publication through this boundary and every relevant source owner fences destructive mutations.
