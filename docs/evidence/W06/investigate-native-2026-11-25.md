# Investigate native integration, 2026-11-25

## Setup

The initial test combined GitHub main `58dea7a8` with the Investigate port. A debug FNDR app was launched in a separate app bundle with `FNDR_DATA_DIR` pointing at a newly seeded office-PM profile. The profile used the installed MiniLM model and had screen capture paused. The native sidebar reported zero captured frames. The owner's vault was not opened by this app. No cloud model was used by Investigate.

## Native observations

- The Smart Reminders query produced a case with 16 memories from four apps, 13 decisions, three recorded completions, and two problems. Step events arrived in the real Tauri webview. The case was observed before automatic storage maintenance.
- A nonexistent Mars lander query widened once and returned nothing found. Stop during a second run returned the panel to idle.
- A recorded completion opened its cited memory's expanded details after the navigation fix. A run did not restart when Search & Ask was reopened after leaving the panel.
- Adding a next step produced the Added state in the disposable synthetic profile. The six-place action showed its second confirmation; the synthetic external destinations were not opened.
- A separate one-memory synthetic profile pointed to a localhost page. Open 1 place called the native opener and the UI reported Opened. This is an actual local open, not a mock or a test of the six external destinations.
- After the app's automatic maintenance completed, the same launch query produced 10 case memories and one recorded completion. All 10 displayed timeline rows were inspected; none was the unrelated hiring event. The expected reduction matters: maintenance merged memories sharing an actual source, so completion matching lost some earlier/later evidence. This run does not establish complete historical recall.
- The app was restarted after stopping the Vite server and the same post-maintenance case appeared, demonstrating that the local demo bundle does not require the development server.

## Reproduced defect and fix

Before the fix, the automatic maintenance pass merged 13 of 40 seeded rows. Two different Google Calendar event URLs had the same continuity key because only the first three path segments were retained. The merged survivor combined a hiring interview with the launch invite, and Investigate displayed the hiring event in the launch case. The post-fix maintenance pass merged 11 rows; the two event URLs remained distinct and the hiring event was absent from the observed launch case. The URL anchor now retains the full path and query and drops the fragment. Capture logs no longer print the anchor, which can contain a private URL. Focused tests cover distinct events, query identity and fragment handling.

## Verification

- `cargo test --locked --test investigate`: 3 passed with real LanceDB and a mock embedder. The native run above used the real local model.
- `cargo test --locked --lib investigate`: 36 passed, including fake-tool controller tests and IPC event/stop tests.
- `cargo test --locked --lib capture::tests::`: 79 passed, including the URL continuity regression.
- `npm test`: 1,060 passed in 136 files. `npm run typecheck`, `npm run build`, and targeted `rustfmt --check` passed. The frontend build reported a large-chunk warning; Rust emitted existing warnings.
- `make qa-vault`: 12 checks passed against a disposable copy of the owner vault. `make qa-retrieval-check PERSONA=office-pm` passed on a fresh synthetic profile. The latter reported four real queries marked weak and one no-match query marked strong; those counts are reported, not gated.

The app bundle and synthetic profile live under this worktree's ignored `src-tauri/target/` and are machine-local build artifacts. `scripts/demo/run-investigate-demo.sh` supplies the required isolated profile environment when reopening them. Do not open the app bundle directly without that environment. The app bundle is not a published release.

## Maintenance preservation fix

A real-model regression reproduced the loss with two dated memories sharing one URL: reclaim returned one row instead of two. Repair now leaves observations separate and updates only low-signal vectors in place. The same regression passes with a mock embedder in the normal suite and with the installed MiniLM model when run explicitly. Both runs used a real temporary LanceDB store and checked IDs, timestamps, next steps, clean text, retained verbatim, a linked chunk and a live frame. Conditional column-only writes were also tested against a deleted row, an edited row and competing vector updates. A non-finite snapshot vector is skipped. Old merge checkpoints are not resumed, and already-merged observations cannot be reconstructed by this change. Capture-time merging and retrieval completeness remain separate limits.

### Native run after the preservation fix

On the merged candidate, a new capture-paused office-PM profile was seeded with 40 records. The native app used the real MiniLM model. The Smart Reminders case showed 16 memories and three recorded completions before automatic repair. After a subsequent full automatic reclaim, whose native log reported 40 records scanned and completion, the same query again showed 16 memories and three recorded completions. Repair progress recorded 40 processed and zero merged. This verifies the observed synthetic case across that cycle, not every possible capture or a real vault. The older profile remains reduced from its earlier merge and was not rewritten.

Merged-candidate checks: 36 Investigate Rust unit tests, three real-store integration tests, the regular maintenance regression and the real-model maintenance regression passed. Typecheck, frontend build and all 1,052 frontend tests passed. `make qa-vault` passed 12 checks on a disposable vault copy; script tests passed. Broader Rust library runs before and after the branch merge each reported 2,203 passed, six failed and 41 ignored: five unrelated mail-import fixtures dated October 14 fell outside their 30-day window on November 25, and the unrelated file-helper deadline test timed out both in the full run and when run alone. An earlier frontend run also failed the unrelated Notch cancel test; that test passed alone and the full merged-candidate frontend suite passed.

### Final guarded maintenance revision

The final native build repeated the same query after its automatic maintenance completed and returned 16 memories and three recorded completions. Guarded embedding updates preserve concurrent changes; the test uses a real temporary LanceDB store with a mock embedder, and the preservation test also runs separately with the installed model. The final Rust library run reported 2,204 passed, six failed and 41 ignored, including the same five unrelated expired mail fixtures and one file-helper timeout listed above. `make qa-vault` passed all 12 checks after the guarded revision.

The full-table storage rewrite and automatic screenshot-file cleanup are deferred because they can race with user edits, deletion or file references. This can retain legacy screenshots, including files outside the app-owned directories, and reclaim less disk space until a safe cleanup path is implemented. The new guard skips non-finite legacy embeddings instead of aborting the pass. Investigate may also omit validated source-backed statements and matches found only in linked chunks; these limitations are not covered by the synthetic case.
