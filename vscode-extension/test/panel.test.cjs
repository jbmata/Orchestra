const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

function createPanel() {
  class Element {
    constructor(tag = 'div') {
      this.tagName = tag;
      this.disabled = true;
      this.hidden = false;
      this.checked = true;
      this.value = '';
      this.textContent = '';
      this.className = '';
      this.placeholder = '';
      this.options = [];
      this.children = [];
      this.listeners = {};
      this.attributes = {};
      this.scrollTop = 0;
      this.scrollHeight = 100;
    }
    addEventListener(name, handler) { this.listeners[name] = handler; }
    setAttribute(name, value) { this.attributes[name] = String(value); }
    getAttribute(name) { return this.attributes[name]; }
    replaceChildren(...children) { this.children = children; this.options = children; }
    append(...children) { this.children.push(...children); }
    add(option) { this.options.push(option); }
    focus() {}
  }

  const ids = [
    'workspace', 'agent-dots', 'agents-updated', 'mode-badge', 'new-chat', 'settings-toggle',
    'settings-drawer', 'settings-close', 'detect', 'agents', 'setting-sandbox', 'setting-worktrees',
    'setting-scope', 'setting-custom-model', 'setting-rounds', 'setting-concurrency', 'setting-idle',
    'timeline', 'empty-state', 'mode-auto', 'mode-single', 'mode-parallel', 'mode-agora',
    'status', 'prompt', 'model-select', 'effort-select', 'send-stop', 'icon-send', 'icon-stop',
  ];
  const elements = Object.fromEntries(ids.map(id => [id, new Element()]));
  elements['settings-drawer'].hidden = true;
  elements['icon-stop'].hidden = true;
  elements['setting-sandbox'].value = 'read-only';
  elements['setting-rounds'].value = '2';
  elements['setting-concurrency'].value = '3';
  elements['setting-idle'].value = '60';
  elements['timeline'].append(elements['empty-state']);

  const outgoing = [];
  let receive;
  const code = readFileSync(path.join(__dirname, '../out/ui/panel.js'), 'utf8').replace(/export \{\};?\s*$/, '');
  vm.runInNewContext(code, {
    window: {
      orchestraHost: {
        postMessage: message => outgoing.push(message),
        subscribe: listener => { receive = listener; },
      },
    },
    document: {
      getElementById: id => elements[id],
      createElement: tag => new Element(tag),
      createElementNS: (_ns, tag) => new Element(tag),
    },
    Option: function(label, value) { return { text: label, value }; },
  });
  return { elements, outgoing, receive };
}

const tick = () => new Promise(resolve => setImmediate(resolve));

function findElements(root, predicate, found = []) {
  if (!root || !Array.isArray(root.children)) return found;
  for (const child of root.children) {
    if (predicate(child)) found.push(child);
    findElements(child, predicate, found);
  }
  return found;
}

test('unified chat forwards auto mode, model, effort, session_id and offers Debatir en Ágora on responses', async () => {
  const { elements, outgoing, receive } = createPanel();
  assert.equal(outgoing.shift().type, 'ready');
  receive({ type: 'ready', workspace: 'Project 🦀' });
  const detection = outgoing.shift();
  receive({
    type: 'response',
    id: detection.id,
    result: [
      {
        agent: 'codex',
        display_name: 'OpenAI Codex CLI',
        installed: true,
        authenticated: true,
        auth_status: 'authenticated',
        version: 'codex-cli 0.172.0',
        known_models: ['gpt-5.3-codex'],
      },
      {
        agent: 'claude',
        display_name: 'Anthropic Claude Code CLI',
        installed: false,
        authenticated: false,
        auth_status: 'unauthenticated',
        version: null,
        known_models: [],
      },
      {
        agent: 'antigravity',
        display_name: 'Google Antigravity CLI',
        installed: true,
        authenticated: false,
        auth_status: 'unknown',
        version: '1.5.17',
        known_models: [],
      },
    ],
  });
  await tick();

  assert.equal(elements.workspace.textContent, 'Project 🦀');
  // Labeled real status pills in header (Codex, Claude, Agy)
  const pillLabels = findElements(elements['agent-dots'], el => el.tagName === 'button').map(
    b => findElements(b, c => c.tagName === 'span').map(s => s.textContent).join(''),
  );
  assert.deepEqual(pillLabels, ['Codex', 'Claude', 'Agy']);

  // Install button for Claude and Login button for Antigravity in Settings
  const installBtn = findElements(elements.agents, el => el.getAttribute('data-install-agent') === 'claude')[0];
  const loginBtn = findElements(elements.agents, el => el.getAttribute('data-login-agent') === 'antigravity')[0];
  assert.ok(installBtn);
  assert.ok(loginBtn);
  installBtn.listeners.click();
  assert.deepEqual({ ...outgoing.shift() }, { type: 'provider-action', action: 'install', agent: 'claude' });
  loginBtn.listeners.click();
  assert.deepEqual({ ...outgoing.shift() }, { type: 'provider-action', action: 'login', agent: 'antigravity' });

  // Send first turn in Auto mode
  elements['model-select'].value = 'codex::gpt-5.3-codex';
  elements['effort-select'].value = 'high';
  elements.prompt.value = 'Review <script>example</script>';
  elements.prompt.listeners.input();
  elements['send-stop'].listeners.click();

  const start = outgoing.shift();
  assert.equal(start.method, 'tasks/start');
  assert.equal(start.params.mode, 'auto');
  assert.equal(start.params.agent, 'codex');
  assert.equal(start.params.model, 'gpt-5.3-codex');
  assert.equal(start.params.effort, 'high');
  assert.equal(start.params.session_id, null);

  receive({ type: 'task', params: { type: 'text', run_id: 'fast', text: '<script>text</script>', delta: true } });
  receive({ type: 'task', params: { type: 'finished', run_id: 'fast', session_id: 'sess-42', text: '<script>text</script> 🦀', error: null } });
  receive({ type: 'response', id: start.id, result: { run_id: 'fast' } });
  await tick();

  // Clicking "Debatir en Ágora" underneath the response launches agora/start with the SAME session_id!
  const debateBtn = findElements(elements.timeline, el => el.tagName === 'button' && el.textContent === 'Debatir en Ágora')[0];
  assert.ok(debateBtn);
  debateBtn.listeners.click();
  const agoraReq = outgoing.shift();
  assert.equal(agoraReq.method, 'agora/start');
  assert.equal(agoraReq.params.session_id, 'sess-42');
  assert.match(agoraReq.params.prompt, /<script>text<\/script> 🦀/);
});

test('agora shares session, renders synthesis + collapsible debate, and settings wheel refreshes agents', async () => {
  const { elements, outgoing, receive } = createPanel();
  outgoing.shift();
  receive({ type: 'ready', workspace: 'Project' });
  const det = outgoing.shift();
  receive({ type: 'response', id: det.id, result: [] });
  await tick();

  // Opening settings triggers a fresh agents/list check
  elements['settings-toggle'].listeners.click();
  assert.equal(elements['settings-drawer'].hidden, false);
  const redetect = outgoing.shift();
  assert.equal(redetect.method, 'agents/list');
  receive({ type: 'response', id: redetect.id, result: [] });
  await tick();
  elements['settings-close'].listeners.click();
  assert.equal(elements['settings-drawer'].hidden, true);

  elements['mode-agora'].listeners.click();
  elements['setting-rounds'].value = '3';
  elements['effort-select'].value = 'max';
  elements.prompt.value = '¿SQLite o JSONL?';
  elements.prompt.listeners.input();
  elements['send-stop'].listeners.click();

  const req = outgoing.shift();
  assert.equal(req.method, 'agora/start');
  assert.equal(req.params.rounds, 3);
  assert.equal(req.params.effort, 'max');
  receive({ type: 'response', id: req.id, result: { run_id: 'ag-1' } });
  await tick();

  receive({
    type: 'task',
    params: {
      type: 'agora_completed',
      run_id: 'ag-1',
      proposal: '¿SQLite o JSONL?',
      participants: ['codex', 'claude'],
      moderator: 'codex',
      synthesis: 'Consenso: usar SQLite para sesiones.',
      rounds: [{
        round: 1,
        kind: 'opening',
        contributions: [{ agent: 'codex', succeeded: true, response: 'SQLite es más seguro.', error: null, duration_ms: 120 }],
      }],
    },
  });
  receive({ type: 'task', params: { type: 'finished', run_id: 'ag-1', session_id: 'sess-agora', text: 'Consenso: usar SQLite para sesiones.', error: null } });
  await tick();

  const details = findElements(elements.timeline, el => el.tagName === 'details');
  assert.equal(details.length, 1);
  const carryBtn = findElements(elements.timeline, el => el.tagName === 'button' && el.textContent === 'Implementar en paralelo')[0];
  assert.ok(carryBtn);
  carryBtn.listeners.click();
  assert.equal(elements['mode-parallel'].getAttribute('aria-selected'), 'true');
  elements['send-stop'].listeners.click();
  const nextReq = outgoing.shift();
  assert.equal(nextReq.method, 'tasks/start');
  assert.equal(nextReq.params.mode, 'parallel');
  assert.equal(nextReq.params.session_id, 'sess-agora');
});

test('parallel/auto graph renders SVG nodes, applies worktree commit, cancels, and handles disconnect', async () => {
  const { elements, outgoing, receive } = createPanel();
  outgoing.shift();
  receive({ type: 'ready', workspace: 'Project' });
  const det = outgoing.shift();
  receive({ type: 'response', id: det.id, result: [] });
  await tick();

  elements['mode-parallel'].listeners.click();
  elements['setting-sandbox'].value = 'workspace-write';
  elements['setting-sandbox'].listeners.change();
  elements.prompt.value = 'Construir módulo';
  elements.prompt.listeners.input();
  elements['send-stop'].listeners.click();

  const req = outgoing.shift();
  assert.equal(req.method, 'tasks/start');
  assert.equal(req.params.mode, 'parallel');
  assert.equal(req.params.sandbox, 'workspace-write');
  assert.equal(req.params.use_worktrees, true);
  assert.equal(req.params.enforce_file_scope, true);
  receive({ type: 'response', id: req.id, result: { run_id: 'plan-1' } });
  await tick();

  assert.equal(elements['icon-stop'].hidden, false);
  receive({
    type: 'task',
    params: {
      type: 'graph_started',
      run_id: 'plan-1',
      goal: 'Construir módulo',
      nodes: [
        { id: 'a', title: 'API', dependencies: [], affected_files: ['src/api.rs'], wave: 0 },
        { id: 'b', title: 'UI', dependencies: [], affected_files: ['src/ui.rs'], wave: 0 },
        { id: 'c', title: 'Merge', dependencies: ['a', 'b'], affected_files: ['src/main.rs'], wave: 1 },
      ],
    },
  });
  receive({
    type: 'task',
    params: {
      type: 'graph_node_updated',
      run_id: 'plan-1',
      node_id: 'c',
      state: 'completed',
      agent: 'codex',
      delta: null,
      output: 'Integración completada',
      error: null,
      worktree: null,
      result_commit: 'abcdef1234567890',
    },
  });
  await tick();

  const svgNodes = findElements(elements.timeline, el => el.tagName === 'g' && el.getAttribute('data-node-id'));
  const svgEdges = findElements(elements.timeline, el => el.tagName === 'path');
  assert.equal(svgNodes.length, 3);
  assert.equal(svgEdges.length, 2);

  const nodeC = svgNodes.find(n => n.getAttribute('data-node-id') === 'c');
  nodeC.listeners.click();
  const applyBtn = findElements(elements.timeline, el => el.tagName === 'button' && el.textContent === 'Aplicar al proyecto')[0];
  assert.ok(applyBtn);
  applyBtn.listeners.click();
  const applyReq = outgoing.shift();
  assert.equal(applyReq.method, 'worktrees/apply');
  assert.equal(applyReq.params.target, 'abcdef1234567890');
  receive({ type: 'response', id: applyReq.id, result: { applied_sha: 'abcdef1234567890' } });
  await tick();

  elements['send-stop'].listeners.click();
  const cancelReq = outgoing.shift();
  assert.equal(cancelReq.method, 'tasks/cancel');
  assert.equal(cancelReq.params.run_id, 'plan-1');

  receive({ type: 'disconnected', message: 'Engine exited' });
  await tick();
  assert.equal(elements['send-stop'].disabled, true);
  assert.match(elements.status.textContent, /Engine exited/);
});
