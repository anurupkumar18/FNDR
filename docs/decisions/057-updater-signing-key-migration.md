# Decision 057: Replace the updater trust root with a manual upgrade

## Status

Approved by the owner on 2026-11-30: "Replace the key; require one manual upgrade". Publication remains gated on the final build, CI and artifact checks.

## Decision

The existing updater key rejected its configured password in real GitHub run 46508890012. The documented empty candidate was identical and skipped. No original backup was found at the documented paths; this does not prove the old key is irrecoverable.

Use a replacement public key in `src-tauri/tauri.conf.json` and new GitHub secrets `TAURI_SIGNING_PRIVATE_KEY_V2` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD_V2`. Preserve both original secrets and all public release history. Do not export the original private key.

The new encrypted private key has a restricted local backup and a macOS Keychain recovery copy; its password is stored in Keychain. A backup-restored copy signed a disposable payload that verified under the replacement public key and failed under the old public key. A modified payload also failed. No off-device backup has been verified. Never place signing secrets in this repository, logs, artifacts or shared handoffs.

Public-key fingerprints are SHA256 of the encoded public-key strings:

- Old: `eb7148c18ce1a51058ddd1ddde67e095744c42d23d3200d1976624ecfcc39b00`.
- Replacement: `297fd611610cae8a88910ea9b5d902d30ea29e72bef7c5c9ed1c1171d48b7613`.

## Consequences

Every installed build carrying the old public key, including the earlier local 0.5.1 build, must be manually replaced once. It cannot authenticate an update signed only by the new key. Keep version 0.5.1 because no public 0.5.1 release or tag exists, and distinguish builds by source commit and checksum.

The release and download page must state the manual-install requirement prominently. After that manual installation, future releases can use the replacement trust root. This does not change memory history, user files, Apple signing credentials or notarization status.

Do not publish until the replacement-key build passes exact-head CI, unpublished release signing/package checks and installed smoke tests. Existing public v0.4.0 lacks updater artifacts; that is not evidence that no old-key installations are affected.
