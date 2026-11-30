# ADR 050: Let foreground work interrupt background review

Status: implemented; focused fixtures and a native sampling cost probe passed.
Date: 2026-11-30.
Decision authority: Kunj delegated engineering choices.

## Decision

Review must stop when the person returns or the machine cannot comfortably run it. The prior graph-job heuristic only checked pause, battery saver, charger/battery and CPU load. Review now has its own resource admission in `system_resources/review.rs`; graph scheduling is unchanged.

Automatic review requires sixty seconds without input, external power, Low Power Mode off, nominal/fair thermal state, acceptable host-memory pressure and normalized one-minute CPU load below 0.60. Available disk space must be at least 2 GiB and five percent of the data volume. Missing, failed or stale measurements defer work. Explicit manual review bypasses the input-idle and external-power requirements, while retaining pause, privacy, low-power, thermal, memory, CPU, disk and foreground-contention checks.

The model admission gate exposes whether foreground work is active or queued. Input and foreground work are checked by the existing fifty-millisecond cancellation monitor. Pressure measurements use native APIs and refresh at most once per five seconds. A sample expires after ten seconds; an individual native decode remains cooperatively cancellable at its existing boundaries.

Sampling is demand driven and allows only one outstanding probe. A blocked filesystem call cannot accumulate abandoned tasks. Admission waits at most 250 milliseconds on a completion notification for a cold sample. This matters because a forty-five-second worker tick would otherwise always find the preceding ten-second sample expired and never run. No process is spawned for these review probes, and no OS wake or sleep-prevention mechanism is added.

Automatic review reserves sixty seconds from a process-local budget before claiming work. The budget permits a 120-second burst and replenishes 120 seconds per fifteen minutes. Only successful provider completion refunds unused reservation time. Cancellation, errors or a dropped waiter retain the full reservation because native decode may still be finishing its next cancellation boundary. The sixty-second deadline is cooperative; this is admission accounting, not a hard bound on native occupancy or energy. A process restart resets it, and the explicit manual batch retains its separate work limits from ADR 048.

Resource cancellation preserves the prior source and description, checkpoints retry without spending a failure attempt, and does not append generated history. The existing settings switch and status layout remain in place.

## Validation

The crate passed 63 memory-review tests, including a provider that raises resource pressure during active work and never completes. Cancellation returned within the fixture's two-second bound, left the source unchanged, and retained zero failed attempts. Ten model-admission tests passed, including active/queued foreground visibility. Three resource fixtures cover admission, stale/single-outstanding sampling and budget reservation/refund. Production main compilation passed.

An explicit read-only native probe sampled this host 100 times using a temporary directory for the disk query: median 83 microseconds, 95th percentile 110 microseconds, maximum 177 microseconds. Cold-cache notification preparation also passed. These measurements include no model inference or personal source data and do not establish whole-app energy, wakeups, capture latency or throughput.

## Limits

The numeric thresholds are conservative admission policy, not calibrated hardware-performance claims. Pressure cancellation may lag the cached sample by five seconds and a native decode boundary. A permanently blocked probe leaves automatic review deferred until restart. The remaining release question is how these bounds affect useful overnight completion and foreground responsiveness in a representative packaged-app replay.
