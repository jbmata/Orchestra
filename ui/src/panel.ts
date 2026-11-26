import type { AgentSummary, TaskEvent, TaskStarted } from './protocol';

declare global {
  interface Window {
    orchestraHost: { postMessage(message: unknown): void; subscribe(listener: (message: unknown) => void): void };
  }
}

const prompt = document.getElementById('prompt') as HTMLTextAreaElement;
const provider = document.getElementById('provider') as HTMLSelectElement;
const run = document.getElementById('run') as HTMLButtonElement;
const cancel = document.getElementById('cancel') as HTMLButtonElement;
const detect = document.getElementById('detect') as HTMLButtonElement;
const response = document.getElementById('response')!;
const status = document.getElementById('status')!;
const agents = document.getElementById('agents')!;
const waiting = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>();
let sequence = 0;
let runId: string | undefined;
let connected = false;
let busy = false;
let earlyEvents: TaskEvent[] = [];

function request<T>(method: string, params: unknown = {}): Promise<T> {
  const id = ++sequence;
  return new Promise((resolve, reject) => {
    waiting.set(id, { resolve: value => resolve(value as T), reject });
    window.orchestraHost.postMessage({ id, method, params });
  });
}

function controls(): void {
  prompt.disabled = !connected;
  provider.disabled = !connected || busy;
  run.disabled = !connected || busy || !prompt.value.trim();
  cancel.disabled = !connected || !runId;
  detect.disabled = !connected || busy;
}

async function detectAgents(): Promise<void> {
  busy = true; controls(); status.textContent = 'Detectando…';
  try {
    const result = await request<AgentSummary[]>('agents/list');
    agents.replaceChildren();
    const selected = provider.value;
    provider.replaceChildren(new Option('Selección automática', ''));
    for (const agent of result) {
      const item = document.createElement('li');
      const name = document.createElement('span'); name.textContent = agent.display_name;
      const state = document.createElement('span'); state.className = 'agent-state';
      state.textContent = !agent.installed ? 'CLI no instalada' : agent.authenticated ? 'Sesión iniciada' : agent.auth_status === 'unknown' ? 'Autenticación por comprobar' : 'Inicia sesión desde su CLI';
      item.append(name, state); agents.append(item);
      if (agent.installed && agent.auth_status !== 'unauthenticated') provider.add(new Option(agent.display_name, agent.agent));
    }
    if (!result.length) agents.textContent = 'No hay proveedores registrados.';
    if (Array.from(provider.options).some(option => option.value === selected)) provider.value = selected;
    status.textContent = 'Listo';
  } catch (error) { status.textContent = String(error); }
  finally { busy = false; controls(); }
}

async function startTask(): Promise<void> {
  if (run.disabled) return;
  busy = true; earlyEvents = []; response.textContent = ''; status.textContent = 'Iniciando…'; controls();
  try {
    const started = await request<TaskStarted>('tasks/start', { prompt: prompt.value, agent: provider.value || null });
    runId = started.run_id; status.textContent = 'Ejecutando…';
    for (const event of earlyEvents) taskEvent(event);
    earlyEvents = [];
  } catch (error) { busy = false; status.textContent = String(error); }
  controls();
}

function taskEvent(event: TaskEvent): void {
  // Notifications can reach the host before its start-response promise is forwarded.
  if (!runId && busy) { earlyEvents.push(event); return; }
  if (event.run_id !== runId) return;
  if (event.type === 'text') {
    response.textContent = event.delta ? response.textContent + event.text : event.text;
  } else if (event.type === 'status') status.textContent = event.message;
  else {
    if (event.text !== null) response.textContent = event.text;
    status.textContent = event.error ?? 'Completado';
    busy = false; runId = undefined; controls();
  }
}

window.orchestraHost.subscribe((incoming: unknown) => {
  if (!incoming || typeof incoming !== 'object') return;
  const message = incoming as Record<string, unknown>;
  if (message.type === 'ready') {
    connected = true;
    document.getElementById('workspace')!.textContent = String(message.workspace);
    void detectAgents();
  } else if (message.type === 'response' && typeof message.id === 'number') {
    const pending = waiting.get(message.id); if (!pending) return;
    waiting.delete(message.id);
    if (typeof message.error === 'string') pending.reject(new Error(message.error));
    else pending.resolve(message.result);
  } else if (message.type === 'task') taskEvent(message.params as TaskEvent);
  else if (message.type === 'disconnected') {
    connected = false; busy = false; runId = undefined;
    for (const pending of waiting.values()) pending.reject(new Error(String(message.message)));
    waiting.clear(); status.textContent = String(message.message); controls();
  }
});
run.addEventListener('click', () => { void startTask(); });
detect.addEventListener('click', () => { void detectAgents(); });
cancel.addEventListener('click', () => {
  if (!runId) return;
  cancel.disabled = true;
  status.textContent = 'Deteniendo…';
  void request('tasks/cancel', { run_id: runId }).catch(error => { status.textContent = String(error); controls(); });
});
prompt.addEventListener('input', controls);
prompt.addEventListener('keydown', event => {
  if ((event.ctrlKey || event.metaKey) && event.key === 'Enter') { event.preventDefault(); void startTask(); }
});
window.orchestraHost.postMessage({ type: 'ready' });
