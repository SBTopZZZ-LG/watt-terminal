import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawn } from 'node:child_process';
import { createProvider } from './provider.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const profile = await mkdtemp(join(tmpdir(), 'watt-mock-'));
await Promise.all(['config', 'data', 'workspace'].map(dir => mkdir(join(profile, dir))));
const server = createProvider();
await new Promise((resolveListen, reject) => {
  server.once('error', reject);
  server.listen(0, '127.0.0.1', resolveListen);
});
const port = server.address().port;
const configDir = join(profile, 'config');
await writeFile(join(configDir, 'settings.json'), JSON.stringify({
  version: 1,
  providers: [{
    id: 'mock',
    name: 'Mock',
    chat_url: `http://127.0.0.1:${port}/v1/chat/completions`,
    stream: true,
    models: [{ id: 'mock-scenarios', source: 'custom' }],
  }],
  default_model: { provider_id: 'mock', model_id: 'mock-scenarios' },
}, null, 2) + '\n');
const env = { ...process.env };
for (const key of Object.keys(env)) {
  if (/^(WATT|AGENT_TERM)_/i.test(key)) delete env[key];
}
Object.assign(env, {
  WATT_CONFIG_DIR: configDir,
  WATT_DATA_DIR: join(profile, 'data'),
  WATT_SECRETS_FILE: join(profile, 'secrets.json'),
  WATT_HISTFILE: join(profile, 'shell-history'),
});
console.log(`Mock mode: isolated profile at ${profile}`);
console.log(`Mock workspace: ${join(profile, 'workspace')}`);
console.log('In the agent bar, send mock:help. Shell commands run for real.');
const npm = process.env.npm_execpath;
if (!npm) throw new Error('Start mock mode with npm run mock.');
const child = spawn(process.execPath, [npm, 'run', 'tauri', 'dev', '--', '--config', 'src-tauri/tauri.mock.conf.json'], { cwd: root, env, stdio: 'inherit' });
child.on('error', error => { console.error(`Could not start Watt: ${error.message}`); server.close(); process.exitCode = 1; });
child.on('exit', (code, signal) => { server.closeAllConnections(); server.close(); process.exitCode = code ?? (signal ? 1 : 0); });
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => child.kill(signal));
