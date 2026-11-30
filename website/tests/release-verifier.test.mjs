import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, writeFile, chmod, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';

const script = new URL('../../scripts/release/verify-updater.mjs', import.meta.url).pathname;
test('release verifier checks signature and manifest binding before publication', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fndr-release-'));
  try {
    const key = Buffer.from('untrusted comment: test key\nkey').toString('base64');
    const sig = Buffer.from('untrusted comment: test signature\nsignature').toString('base64');
    const archive = 'FNDR.app.tar.gz';
    await writeFile(join(dir, archive), 'fixture');
    await writeFile(join(dir, `${archive}.sig`), sig);
    await writeFile(join(dir, 'config.json'), JSON.stringify({version:'0.5.1',plugins:{updater:{pubkey:key}}}));
    await writeFile(join(dir, 'minisign'), '#!/bin/sh\nexit "${VERIFY_EXIT:-0}"\n');
    await chmod(join(dir, 'minisign'), 0o755);
    const path = `${dir}:${process.env.PATH}`;
    const manifest = {version:'0.5.1',platforms:{'darwin-aarch64':{url:`https://github.com/anurupkumar18/FNDR/releases/download/v0.5.1/${archive}`,signature:sig}}};
    const run = (exit='0') => spawnSync(process.execPath, [script, dir, join(dir,'config.json'), join(dir,'latest.json'), 'v0.5.1'], {env:{...process.env,PATH:path,VERIFY_EXIT:exit}}).status;
    await writeFile(join(dir,'latest.json'), JSON.stringify(manifest));
    assert.equal(run(), 0);
    assert.notEqual(run('1'), 0);
    manifest.platforms['darwin-aarch64'].url += '.wrong';
    await writeFile(join(dir,'latest.json'), JSON.stringify(manifest));
    assert.notEqual(run(), 0);
    manifest.platforms['darwin-aarch64'].url = `https://github.com/anurupkumar18/FNDR/releases/download/v0.5.1/${archive}`;
    manifest.platforms['darwin-aarch64'].signature = 'wrong';
    await writeFile(join(dir,'latest.json'), JSON.stringify(manifest));
    assert.notEqual(run(), 0);
    manifest.platforms['darwin-aarch64'].signature = sig;
    manifest.version = '0.5.0';
    await writeFile(join(dir,'latest.json'), JSON.stringify(manifest));
    assert.notEqual(run(), 0);
    manifest.version = '0.5.1';
    await writeFile(join(dir,'latest.json'), JSON.stringify(manifest));
    await writeFile(join(dir, 'duplicate.app.tar.gz'), 'fixture');
    assert.notEqual(run(), 0);
  } finally { await rm(dir, {recursive:true,force:true}); }
});

test('signing preflight selects only a verified configured or empty password', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fndr-signing-test-'));
  try {
    const config = join(dir, 'config.json');
    const output = join(dir, 'output');
    const signer = join(dir, 'signer');
    const verifier = join(dir, 'minisign');
    const preflight = new URL('../../scripts/release/signing-preflight.mjs', import.meta.url).pathname;
    const sig = Buffer.from('untrusted comment: signature\nsignature').toString('base64');
    const key = Buffer.from('untrusted comment: key\nkey').toString('base64');
    await writeFile(config, JSON.stringify({version:'0.5.1',plugins:{updater:{pubkey:key}}}));
    await writeFile(signer, `#!/bin/sh\nif [ "$TEST_MODE" = timeout ]; then exec sleep 3; fi\nif [ "$TEST_MODE" = fail ]; then echo "secret-sentinel Wrong password for that key" >&2; exit 1; fi\nif [ "$TEST_MODE" = decode ]; then echo "secret-sentinel failed to decode secret key" >&2; exit 1; fi\nif [ "$TEST_MODE" = empty ] && [ -n "$TAURI_SIGNING_PRIVATE_KEY_PASSWORD" ]; then exit 1; fi\nprintf '${sig}' > "$3.sig"\n`);
    await writeFile(verifier, '#!/bin/sh\n[ "$TEST_MODE" != wrongkey ]\n');
    await chmod(signer, 0o755);
    await chmod(verifier, 0o755);
    const run = async (mode, timeout = '1000', password = 'configured-fixture', executable = signer) => {
      await writeFile(output, '');
      const result = spawnSync(process.execPath, [preflight, config, executable, timeout], {env:{...process.env,PATH:`${dir}:${process.env.PATH}`,GITHUB_OUTPUT:output,TAURI_SIGNING_PRIVATE_KEY:'fixture',TAURI_SIGNING_PRIVATE_KEY_PASSWORD:password,TEST_MODE:mode}});
      return {status:result.status, output:await (await import('node:fs/promises')).readFile(output,'utf8'), logs: `${result.stdout ?? ''}${result.stderr ?? ''}`};
    };
    assert.equal((await run('configured')).output, 'mode=configured\n');
    assert.equal((await run('empty')).output, 'mode=empty\n');
    for (const mode of ['fail','decode','wrongkey']) {
      const result = await run(mode);
      assert.notEqual(result.status, 0);
      assert.equal(result.output, '');
      assert.ok(!result.logs.includes('secret-sentinel'));
      assert.match(result.logs, mode === 'fail' ? /signer_password_rejected/ : mode === 'decode' ? /signer_key_decode_rejected/ : /verification_failed/);
    }
    const timeout = await run('timeout', '100');
    assert.notEqual(timeout.status, 0);
    assert.equal(timeout.output, '');
    assert.match(timeout.logs, /code=timeout/);
    const missing = await run('configured', '1000', 'configured-fixture', join(dir, 'missing'));
    assert.match(missing.logs, /code=executor_missing/);
    const skipped = await run('fail', '1000', '');
    assert.match(skipped.logs, /same_candidate_skipped/);
    assert.equal((skipped.logs.match(/signer_password_rejected/g) || []).length, 1);
  } finally { await rm(dir, {recursive:true,force:true}); }
});
