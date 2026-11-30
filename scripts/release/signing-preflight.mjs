import { appendFile, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';

const [configPath, signerPath, timeoutArg] = process.argv.slice(2);
const timeout = timeoutArg ? Number(timeoutArg) : 30_000;
if (!configPath || !signerPath || !process.env.GITHUB_OUTPUT || !Number.isFinite(timeout) || timeout <= 0) throw new Error('Invalid signing preflight configuration');
const dir = await mkdtemp(join(tmpdir(), 'fndr-signing-preflight-'));
const archive = join(dir, 'FNDR.app.tar.gz');
const verifier = new URL('./verify-updater.mjs', import.meta.url).pathname;
try {
  await writeFile(archive, 'FNDR updater signing preflight\n');
  let accepted = false;
  for (const mode of ['configured', 'empty']) {
    await rm(`${archive}.sig`, { force: true });
    const env = { ...process.env, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: mode === 'configured' ? (process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? '') : '' };
    const signed = spawnSync(resolve(signerPath), ['signer', 'sign', archive], { env, stdio: 'ignore', timeout });
    if (signed.status !== 0) continue;
    const verified = spawnSync(process.execPath, [verifier, dir, resolve(configPath)], { env, stdio: 'ignore', timeout });
    if (verified.status !== 0) continue;
    await appendFile(process.env.GITHUB_OUTPUT, `mode=${mode}\n`);
    console.log(`Updater signing preflight passed (${mode}).`);
    accepted = true;
    break;
  }
  if (!accepted) throw new Error('Updater signing preflight failed for configured and empty password modes');
} finally {
  await rm(dir, { recursive: true, force: true });
}
