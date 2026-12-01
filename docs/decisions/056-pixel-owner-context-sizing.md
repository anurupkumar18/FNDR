# ADR 056: Size and reuse the pixel owner's context at request boundaries

Status: accepted for a separate review candidate under Kunj's delegated engineering authority; not merged or installed.
Date: 2026-11-30

## Problem

The safe lexical pixel owner from ADR 052 retained a fixed 32768-token context even for a 395-token input. Its small-request ready footprint was about 5.1 GiB, while replacing it without lifetime discipline could reintroduce the native teardown defect.

## Decision

Keep model, projector and optional llama context on the existing owner thread. Tokenize unchanged input, compute checked maximum token/position demand plus 768 output and 256 buffer, round to 512 with minimum 2048. Reuse equal capacity. On a changed bucket, check cancellation, destroy the old context, allocate one replacement, check cancellation again and once more immediately before prefill. Shrink on a later small request; do not add an idle timer.

When the full checked reservation cannot fit 32768, use the original fixed32768 path without a new reject/truncate rule. Only fitted buckets promise full headroom. Retain unchanged prompt, sampler, model options, image processing, parser and output cap. Native constructor/prefill cancellation remains cooperative at boundaries.

## Alternatives

- Fixed32768 remains simpler but wastes common-case resident memory.
- Grow-only caching retains the large-image allocation indefinitely.
- A fresh context per request discards useful same-bucket reuse.
- Idle shrink timers introduce wakes and extra lifecycle states without helping the measured active sequence.
- Smaller image caps, truncated inputs or reduced generation caps alter quality and are excluded.

## Evidence and consequences

The [preregistered public API qualification](../evidence/pixel-owner-context-2026-11-30.md) ran 25 normal-exit processes and 127 successful calls. Exact full parsed outputs, input and prompt hashes matched the fixed owner. Common ready/peak RSS fell 59.9% to 64.3%; all 16 warm request-position latency gates passed, including allocation and grow/shrink. Eight cycles grew post-warm small-ready RSS by 9.5625 MiB, below the 128 MiB guard, and exactly one context was live.

Malformed input, injected allocation failure, cancellation, targeted unload/reinstall and global shutdown recovered. Active native prefill cancellation took 10.9 seconds, so this decision adds no hard cancellation-latency promise. The measurements used a 48 GB host and synthetic inputs; real near-cap fallback and whole-app pressure on smaller hosts remain unqualified.
