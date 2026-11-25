# Investigate native integration, 2026-11-25

## Setup

The current worktree combines GitHub main `58dea7a8` with the uncommitted Investigate port. A debug FNDR app was launched in a separate app bundle with `FNDR_DATA_DIR` pointing at a newly seeded office-PM profile. The profile used the installed MiniLM model and had screen capture paused. The native sidebar reported zero captured frames. The owner's vault was not opened by this app. No cloud model was used by Investigate.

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

The app bundle and synthetic profile live under this worktree's ignored `src-tauri/target/` and are machine-local build artifacts. `scripts/demo/run-investigate-demo.sh` supplies the required isolated profile environment when reopening them. Do not open the app bundle directly without that environment. Neither the app nor the uncommitted port is a published release.

## Maintenance preservation fix

A real-model regression reproduced the loss with two dated memories sharing one URL: reclaim returned one row instead of two. Repair now leaves observations separate and updates only low-signal vectors in place. The same regression passes with a mock embedder in the normal suite and with the installed MiniLM model when run explicitly. Both runs used a real temporary LanceDB store and checked IDs, timestamps, next steps, clean text, retained verbatim and a linked chunk. Old merge checkpoints are not resumed, and already-merged observations cannot be reconstructed by this change. Capture-time merging and retrieval completeness remain separate limits.
