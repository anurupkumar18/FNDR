import { readFile, readdir, writeFile } from 'node:fs/promises';
import { basename, join } from 'node:path';
import { spawnSync } from 'node:child_process';

const [bundleDir, configPath, manifestPath, tag] = process.argv.slice(2);
if (!bundleDir || !configPath) throw new Error('Expected bundle directory and Tauri config');
const files = await readdir(bundleDir);
const archives = files.filter((name) => name.endsWith('.app.tar.gz'));
if (archives.length !== 1) throw new Error('Expected exactly one updater archive');
const archive = archives[0];
const signature = (await readFile(join(bundleDir, `${archive}.sig`), 'utf8')).trim();
const config = JSON.parse(await readFile(configPath, 'utf8'));
const publicKey = Buffer.from(config.plugins.updater.pubkey, 'base64').toString('utf8');
const decodedSignature = Buffer.from(signature, 'base64').toString('utf8');
if (!publicKey.startsWith('untrusted comment:') || !decodedSignature.startsWith('untrusted comment:')) throw new Error('Invalid updater key or signature encoding');
const keyPath = join(bundleDir, '.verification.pub');
const sigPath = join(bundleDir, '.verification.sig');
await writeFile(keyPath, publicKey);
await writeFile(sigPath, decodedSignature);
const result = spawnSync('minisign', ['-V', '-m', join(bundleDir, archive), '-p', keyPath, '-x', sigPath], { stdio: 'inherit' });
if (result.status !== 0) throw new Error('Updater signature verification failed');
if (manifestPath) {
  const manifest = JSON.parse(await readFile(manifestPath, 'utf8'));
  const entry = manifest.platforms?.['darwin-aarch64'];
  const expectedUrl = `https://github.com/anurupkumar18/FNDR/releases/download/${tag}/${encodeURIComponent(basename(archive))}`;
  if (tag !== `v${config.version}` || manifest.version !== config.version || entry?.url !== expectedUrl || entry?.signature?.trim() !== signature) throw new Error('Updater manifest does not match the verified archive');
}
