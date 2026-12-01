# Daily outputs: source-backed repair, 2026-11-30

The default standup range selected a day with no eligible captures, while production activity events had zero-duration spans. The repaired output offers Today, labels its selected dates, presents bounded retained observations or permitted capture metadata, and calls a zero-span timesheet capture coverage rather than worked time.

## Scope and verification

- Source commits: date controls `0219a131`, source admission and output UI `bfcbf87f`, snapshot recovery `82e994be`; the shared privacy-stamp endpoint was the prerequisite. Tests below are for the respective candidate states, not an installed release.
- `CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=/Users/kunjrathod/FNDR/src-tauri/target cargo test --manifest-path src-tauri/Cargo.toml --locked --lib outputs::` passed 75 tests. The final queued send/export tests cover a fake sink, policy changes, kill-switch and allowlist rejection, and a blocked export worker. `cargo check --manifest-path src-tauri/Cargo.toml --locked --bin fndr` passed. Logs: `/tmp/fndr-daily-complete-native.log` and `/tmp/fndr-daily-complete-main.log`.
- `/usr/local/bin/node ./node_modules/vitest/vitest.mjs run` passed 1,137 tests after snapshot recovery; TypeScript `tsc --noEmit` and the Vite production build passed. Logs: `/tmp/fndr-daily-recovery-committed.log` and `/tmp/fndr-daily-recovery-committed-build.log`.
- A synthetic AppShell browser check covered dark and light at 1,280 px and dark at 768 px, numbered accessible source controls, Today, source navigation and a 1,024-character unbroken source without horizontal overflow. Local counts-only report: `work/daily-output-browser-report.json` in the parent workspace. No native input or owner text was used in this check.

## Disposable-copy replay

A protected disposable copy was read locally without exporting owner text or IDs. Yesterday had no eligible records. Today the baseline had 17 eligible memories: legacy standup returned 9 lines and weekly status 15; the checked candidate returned 10 included captures, with 4 exact quotes and 6 metadata-only entries. Its timesheet displayed 10 capture entries plus 6 app-count lines, with duration unrecorded; the legacy timesheet had no lines. Over the prior seven days, the candidate selected 12 entries with partial coverage; 4 contained exact quotes. The legacy weekly output had 23 lines. These counts do not establish semantic parity or completion accuracy.

The paired diagnostic used one warm and one measured observation per range and kind; today the checked runs were about 1.1-1.2 seconds and legacy runs about 2.9-3.2 seconds. These small samples are not a performance claim. The replay used a pre-commit working draft preceding the final equivalent quote-selector extraction and dispatch test seam; it is not an exact `bfcbf87f` binary benchmark. Counts and times only: `/tmp/fndr-daily-final-copy.log`.

Quotes longer than 1,024 characters fall back to capture metadata; the six metadata-only entries were not classified by cause, so the number due to length is unknown. Selection is capped and may omit relevant items. The final rechecks are point-in-time admission checks; they cannot retract bytes after an authorized export or send begins. The old generated activity summaries were not treated as verified completion, and no prompt text or prompt version changed. Actual installed behavior and broad usefulness remain unqualified.

## Integrated source check

The combined retained scheduler and Daily source at `9d30cebc` passed the full locked native suite: 2,555 passed across 28 test groups, 52 ignored; the library accounted for 2,421 passes and 48 ignored. The process exited normally. Local log: `work/daily-scheduler-integrated-native.log` in the parent workspace. No proactive privacy draft or scanner dependency was included.

The integrated frontend tree `86106d362f0b8bd95c2b683823b7f45df381f621` matches the worker's exact checked tree: 1,137 frontend tests, TypeScript and production build passed. The integrated production frontend build also passed. The later evidence-only commits do not change the checked functional trees; exact final-head hosted and packaged qualification remains separate.

## Literal export qualification

Export source commit `f77a5b08` closes a separate formatting boundary: retained screen text could previously create Markdown links, headings or active Slack control syntax. Markdown now places scalar source values in dynamically delimited inline code and multiline observations in list-indented fenced code. Citations remain outside the literal block. Linear proposals over 50,000 characters are refused before approval rather than truncating a fence or its citations. Slack approvals use plain text; the transport escapes its three control characters and disables Markdown, parsing and unfurls.

The candidate passed 81 Daily native tests and the main binary check. Actual Rust-rendered adversarial fixtures passed CommonMark (markdown-it) and GFM (Pandoc): markup, URLs, email addresses, backtick runs, source IDs and internal blank lines stayed literal. Twelve maximum-length source observations fit without trimming; exact-limit Linear content was accepted unchanged and oversized content refused. Slack verification used a localhost fake webhook, with no live send. CRLF normalizes to LF, and Pandoc can omit one terminal newline; no cross-renderer byte-equivalence claim is made. Logs: `/tmp/fndr-daily-export-readable-complete.log` and `/tmp/fndr-daily-export-readable-main.log`; parent-workspace parser check: `work/daily-markdown-readable-check.py`.

The changes reuse the existing renderer and transports, add no production dependency, and do not change model prompts. The earlier numeric-entity candidate was rejected because its approval preview was unreadable; it is not part of this source.
