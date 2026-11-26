const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

function panel() {
  class Element {
    disabled = true; value = ''; textContent = ''; options = []; children = []; listeners = {};
    addEventListener(name, handler) { this.listeners[name] = handler; }
    replaceChildren(...children) { this.children = children; this.options = children; }
    append(...children) { this.children.push(...children); }
    add(option) { this.options.push(option); }
  }
  const elements = Object.fromEntries(['prompt', 'provider', 'run', 'cancel', 'detect', 'response', 'status', 'agents', 'workspace'].map(id => [id, new Element()]));
  const outgoing = []; let receive;
  const code = readFileSync(path.join(__dirname, '../out/ui/panel.js'), 'utf8').replace(/export \{\};?\s*$/, '');
  vm.runInNewContext(code, {
    window: { orchestraHost: { postMessage: message => outgoing.push(message), subscribe: listener => { receive = listener; } } },
    document: { getElementById: id => elements[id], createElement: () => new Element() },
    Option: function(label, value) { return { text: label, value }; },
  });
  return { elements, outgoing, receive };
}

const tick = () => new Promise(resolve => setImmediate(resolve));

test('shared panel handles fast completion before start acknowledgement and renders text safely', async () => {
  const { elements, outgoing, receive } = panel();
  assert.equal(outgoing.shift().type, 'ready');
  receive({ type: 'ready', workspace: 'Project 🦀' });
  const detection = outgoing.shift();
  receive({ type: 'response', id: detection.id, result: [{ agent: 'codex', display_name: 'Codex', installed: true, authenticated: true, auth_status: 'authenticated' }] });
  await tick();
  assert.equal(elements.workspace.textContent, 'Project 🦀');
  elements.prompt.value = 'Review <script>example</script>';
  elements.prompt.listeners.input();
  assert.equal(elements.run.disabled, false);
  elements.run.listeners.click();
  const start = outgoing.shift();
  assert.equal(start.method, 'tasks/start');
  assert.equal(start.params.agent, null);
  receive({ type: 'task', params: { type: 'text', run_id: 'fast', text: '<script>text</script>', delta: true } });
  receive({ type: 'task', params: { type: 'finished', run_id: 'fast', session_id: 'session', text: '<script>text</script> 🦀', error: null } });
  receive({ type: 'response', id: start.id, result: { run_id: 'fast' } });
  await tick();
  assert.equal(elements.response.textContent, '<script>text</script> 🦀');
  assert.equal(elements.status.textContent, 'Completado');
  assert.equal(elements.run.disabled, false);
  assert.equal(elements.cancel.disabled, true);
});

test('panel cancels by run id and disables controls after disconnect', async () => {
  const { elements, outgoing, receive } = panel(); outgoing.shift();
  receive({ type: 'ready', workspace: 'Project' });
  const detect = outgoing.shift(); receive({ type: 'response', id: detect.id, result: [] }); await tick();
  elements.prompt.value = 'Task'; elements.prompt.listeners.input(); elements.run.listeners.click();
  const start = outgoing.shift(); receive({ type: 'response', id: start.id, result: { run_id: 'slow' } }); await tick();
  assert.equal(elements.cancel.disabled, false);
  elements.cancel.listeners.click();
  const cancel = outgoing.shift(); assert.equal(cancel.method, 'tasks/cancel'); assert.equal(cancel.params.run_id, 'slow');
  receive({ type: 'disconnected', message: 'Engine exited' }); await tick();
  assert.equal(elements.run.disabled, true); assert.equal(elements.cancel.disabled, true);
  assert.match(elements.status.textContent, /Engine exited/);
});
