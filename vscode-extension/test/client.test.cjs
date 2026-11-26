const { test, mock } = require('node:test');
const assert = require('node:assert/strict');
const { once } = require('node:events');
const cp = require('node:child_process');
const { mkdtempSync, rmSync } = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { OrchestraClient } = require('../out/vscode-extension/src/client.js');

test('client preserves arguments, split Unicode, cancellation and errors', { timeout: 5000 }, async t => {
  const spawn = cp.spawn;
  t.mock.method(cp, 'spawn', (file, args, options) => {
    assert.equal(file, 'orchestra-server');
    assert.deepEqual(args, ['--workspace', process.cwd()]);
    assert.equal(options.shell, false);
    assert.equal(options.windowsHide, true);
    return spawn(process.execPath, [path.join(__dirname, 'fixture-server.cjs')], options);
  });
  const client = new OrchestraClient('orchestra-server', process.cwd(), () => {});
  t.after(() => client.dispose());
  assert.equal((await client.initialize()).protocol_version, 1);
  const [agents, missing] = await Promise.all([
    client.request('agents/list'),
    client.request('unknown').then(() => assert.fail('expected error'), error => error.message),
  ]);
  assert.equal(agents[0].agent, 'codex');
  assert.equal(missing, 'method not found');
  const text = once(client, 'task');
  const started = await client.request('tasks/start', { prompt: '🦀', agent: null });
  assert.equal((await text)[0].text, 'acción 🦀');
  const done = once(client, 'task');
  assert.equal((await client.request('tasks/cancel', { run_id: started.run_id })).cancelled, true);
  assert.equal((await done)[0].error, 'cancelled');
});

test('malformed output and process exit reject pending requests', { timeout: 5000 }, async t => {
  const spawn = cp.spawn;
  t.mock.method(cp, 'spawn', (_file, _args, options) => spawn(process.execPath, [path.join(__dirname, 'fixture-server.cjs')], options));
  for (const method of ['broken', 'crash']) {
    const client = new OrchestraClient('fixture', process.cwd(), () => {});
    t.after(() => client.dispose());
    await client.initialize();
    await assert.rejects(client.request(method), /inválida|cerró/);
    await assert.rejects(client.request('agents/list'), /desconectado/);
  }
});

test('client speaks to the real Rust server without invoking providers', { timeout: 5000 }, async t => {
  mock.restoreAll();
  const workspace = mkdtempSync(path.join(os.tmpdir(), 'orchestra rpc '));
  const executable = path.resolve(__dirname, '../../target/debug', process.platform === 'win32' ? 'orchestra-server.exe' : 'orchestra-server');
  const client = new OrchestraClient(executable, workspace, () => {});
  t.after(() => { client.dispose(); setTimeout(() => rmSync(workspace, { recursive: true, force: true }), 1000).unref(); });
  const initialized = await client.initialize();
  assert.equal(initialized.protocol_version, 1);
  assert.ok(initialized.workspace.endsWith(path.basename(workspace)));
  await assert.rejects(client.request('unknown'), /method not found/);
  await assert.rejects(client.request('tasks/start', { prompt: 'x', agent: 'invalid' }), /unknown agent/);
});
