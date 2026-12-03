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

function diagnostic(stage, result) {
  const codes = { ENOENT: 'executor_missing', EACCES: 'executor_denied', ETIMEDOUT: 'timeout', ENOBUFS: 'output_limit' };
  const signals = new Set(['SIGTERM', 'SIGKILL', 'SIGABRT']);
  const code = codes[result.error?.code] ?? (result.error ? 'executor_other' : 'none');
  const status = Number.isInteger(result.status) && result.status >= 0 && result.status <= 255 ? result.status : 'none';
  const signal = signals.has(result.signal) ? result.signal : 'none';
  let category = stage === 'signer' ? 'signer_failed_unknown' : 'verification_failed';
  if (result.error) category = 'executor_failed';
  else if (stage === 'signer') {
    const output = `${result.stdout ?? ''}\n${result.stderr ?? ''}`;
    if (/Wrong password for that key|incorrect updater private key password/i.test(output)) category = 'signer_password_rejected';
    else if (/failed to decode secret key/i.test(output)) category = 'signer_key_decode_rejected';
  }
  console.log(`preflight stage=${stage} category=${category} exit=${status} code=${code} signal=${signal}`);
}
try {
  await writeFile(archive, 'FNDR updater signing preflight\n');
  let accepted = false;
  const modes = process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ? ['configured', 'empty'] : ['configured'];
  if (modes.length === 1) console.log('preflight same_candidate_skipped');
  for (const mode of modes) {
    await rm(`${archive}.sig`, { force: true });
    const env = { ...process.env, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: mode === 'configured' ? (process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? '') : '' };
    const signed = spawnSync(resolve(signerPath), ['signer', 'sign', archive], { env, stdio: ['ignore', 'pipe', 'pipe'], encoding: 'utf8', timeout, maxBuffer: 16 * 1024 });
    if (signed.status !== 0) { diagnostic('signer', signed); continue; }
    const verified = spawnSync(process.execPath, [verifier, dir, resolve(configPath)], { env, stdio: ['ignore', 'pipe', 'pipe'], encoding: 'utf8', timeout, maxBuffer: 16 * 1024 });
    if (verified.status !== 0) { diagnostic('verification', verified); continue; }
    await appendFile(process.env.GITHUB_OUTPUT, `mode=${mode}\n`);
    console.log(`Updater signing preflight passed (${mode}).`);
    accepted = true;
    break;
  }
  if (!accepted) throw new Error('Updater signing preflight failed');
} finally {
  await rm(dir, { recursive: true, force: true });
}
