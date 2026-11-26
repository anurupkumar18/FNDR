# Investigate demonstration

The local demo app is already open on a synthetic office-PM profile. Screen capture is paused. The sample memories are fictional and the profile is separate from the owner's vault.

If FNDR has been quit, relaunch from this worktree:

```sh
./scripts/demo/run-investigate-demo.sh
```

The launcher requires the local demo bundle and profile in this worktree's `src-tauri/target/`. It refuses to start while FNDR is already running. Use the launcher rather than opening the bundle directly, so the app receives the synthetic profile path.

## Two-minute walkthrough

1. Open **Search & Ask FNDR** from the sidebar. Enter `catch me up on the Smart Reminders launch` and select **Investigate**.
2. Open **Details** on the activity trace. Explain that FNDR searches, follows a work thread across apps, reads relevant to-dos, and checks the case. The trace shows counts rather than memory content.
3. Point out the sources, decisions, problems, next steps, and **Recorded as done**. Select **Close LL-1482** to open the cited memory's details, then close the details and return to Search & Ask.
4. Run `the Mars lander budget spreadsheet` to show the no-match result.
5. If showing places, select **Open 6 places** and then **Not now**. The sample includes fictional paths on external domains. The actual opener was separately tested with a localhost-only fixture.

The fresh synthetic profile produced 16 memories and three recorded completions before and after automatic repair and reclaim. The earlier maintenance implementation reduced this case to 10 and one; the repair now preserves separate observations. Present this as a synthetic demonstration, not proof of complete recall on a real vault. Capture-time merging and retrieval can still limit what is available.
