# FNDR replacement installed, 0.5.1 release in progress

The replacement app is installed, backed up and signature-verified. The user reported normal manual typing after installation; earlier repetition correlated with computer control and has no proven root cause. Do not infer a keyboard fix.

## Current state

The previously installed production source `1b28eafd60914748bb7d4e0647a75aa874e533d4` built in 10m 03s; later Calendar recovery and 0.5.1 version commits add production changes. Its main SHA256 `1481804c2840c357e4c4257c1583b6aa964320bfa4d8e560b133608b5d4f1240`. ZIP SHA256 `d9e628a9afb848c4ec8b86a4a52d45d626d21c98a6b2c0c5b26dc84462e53e70`. The user-facing output folder has the ZIP, verified previous-version backup and installation/build receipts. Its installer left profile/models untouched and did not launch the app.

Branch `feat/pixel-context-owner` is published on both GitHub and GitLab. Review head before this evidence-only handoff is `f6a6767e`. [GitHub 76](https://github.com/anurupkumar18/FNDR/pull/76) / [GitLab 70](https://capstone.cs.utah.edu/fndr/fndr/-/merge_requests/70) remain Draft, stacked on the AI fabric parent. No merge. Worktree is clean except the intentionally untracked dependency symlink; no worker owns in-flight source edits.

## Verification and limits

Final library 2,404 passed / 48 ignored; frontend after Calendar recovery 1,123 passed, TypeScript/build passed; the 1b28eafd release compiled. Prior complete locked suite 2,536 passed / 52 ignored before final child-owner/legacy-source corrections; affected library regressions passed afterward. Source/installed app/fresh ZIP extraction passed deep strict signatures. Main and five helpers are arm64 with system dylibs only.

Packaged Foundation helper passed 15 actual constrained calls across 3 suites, following 20 prior installed-helper calls. The only local reply output is fixed acknowledgment/clarification/no-fill selected by a strict enum; arbitrary local prose is disabled after rejected 2B/4B/Foundation candidates. Local form fallback uses unambiguous saved name/email fields. Configured-provider full drafting remains primary and global config/credentials are untouched. Cleanup tests verify child reap and shared model pipeline ownership after waiter drop. The user confirmed Smart Fill worked in Messages and its glow was visible in a recording; the provider used is unconfirmed.

Newly installed Files helper plus existing EmbeddingGemma 2 assets indexed 5 synthetic files in 4.8s, 0 failed / 5 vectors, 5/5 expected first-place results, 2 code positives and 3 unrelated-code refusals. This evaluator used a disposable index. The actual installed index had five pending synthetic files / zero vectors before replacement; after unlock it reached five completed files / five vectors. The user confirmed `copper orchid` ranked first in the real UI. See `files/service.rs:index_path` and `files/store.rs:counts`. Do not seed or rewrite owner databases.

The owner-vault disposable-copy gate failed 3/12 checks: one unsupported activity label and two voice checks. Known-title recall 33/33, gist 34/37, unrelated strong 0. Full-display background privacy and mixed legacy provenance remain open; rich visual descriptions and known unbound source claims are withheld. Original history remains stored and unverified descriptions are collapsed in Home/Vault. Related/aggregate metadata still has limitations. The user retracted an earlier Calendar success report: diagnostics showed not_determined, then the warning disappeared after a permission toggle and grant. The user subsequently confirmed Calendar worked in installed 0.5.1; the authorization mechanism and detailed meeting-content quality were not established. Overnight behavior, actual pressure, minimum hardware and launch readiness remain unqualified.

## Ordered continuation

1. Complete the 0.5.1 release and github.io distribution after resolving signing. [Run 46508890012](https://github.com/anurupkumar18/FNDR/actions/runs/46508890012) rejected the configured empty password; the duplicate empty attempt was skipped and the macOS release build did not run. No release was published. Recover the original matching key/password or obtain explicit approval for a new-key migration that requires a one-time manual reinstall of old-key installations. Preserve the original secrets. Native CI [run 46506605012](https://github.com/anurupkumar18/FNDR/actions/runs/46506605012) is pending; do not claim it passed.
2. Calendar Home recovery (`79881c55`, `0d01f2c5`) is tested in frontend; the user confirmed it worked in installed 0.5.1. Verify detailed meeting content separately.
3. Continue bounded native validation without submitting messages or exposing private captures. Keep all C01-C28 open until their complete release gates pass.

## Process correction

A nonempty model output passed an early test while copying the source conversation. Semantic review and stronger fixed tests rejected it; later tests separated helper lifecycle, content usefulness and host abstention. Keep that separation. Repeated automation input must trigger a manual canary and source diagnosis, not another input retry or an unsupported keyboard patch.

Details: [regression report](../evidence/demo-ai-regressions-2026-11-30.md), [Files fixtures](../evidence/demo-files-2026-11-30/README.md), existing full task manifest and user-facing validation report in the workspace outputs.

0.5.1 source `ec2d0b40` produced a 62,159,961-byte ZIP (SHA256 `0f49cdb3a8677e7577bdd43d5185cfa65fd43fc9712d0cf5306b29aaae89741d`); main SHA256 `9259ec2e4c34b5e02f778ede891eda39090f56937746dae0b337a744751c213d`. Source and ZIP round-trip signatures passed; all five helpers match the tested 1b28eafd installation byte for byte. Installation completed.

The 0.5.1 app is installed at `/Applications/FNDR.app`; deep strict signature and hash checks passed, with verified backup `outputs/FNDR-previous-installed-20261130-132610.zip`. The installer did not change user data. After reopening 0.5.1, the user confirmed normal typing and that Calendar worked. The authorization mechanism was not observed.
