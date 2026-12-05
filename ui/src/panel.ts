import type {
  AgentSummary,
  AgoraRoundSummary,
  EffortLevel,
  ExecutionMode,
  GraphNodeSummary,
  SandboxMode,
  TaskEvent,
  TaskStarted,
  WorktreeApplied,
} from './protocol';

declare global {
  interface Window {
    orchestraHost: {
      postMessage(message: unknown): void;
      subscribe(listener: (message: unknown) => void): void;
    };
  }
}

type TurnMode = 'auto' | 'single' | 'parallel' | 'agora';

interface GraphNodeRuntime extends GraphNodeSummary {
  state: string;
  agent: string | null;
  output: string;
  error: string | null;
  worktree: string | null;
  result_commit: string | null;
}

interface ActiveRunView {
  mode: TurnMode;
  bubble: HTMLElement;
  bodyText: HTMLElement;
  tagEl: HTMLElement;
  graph?: {
    goalEl: HTMLElement;
    canvasWrap: HTMLElement;
    inspector: HTMLElement;
    nodes: Map<string, GraphNodeRuntime>;
    order: string[];
    selectedId: string | null;
  };
}

const SVG_NS = 'http://www.w3.org/2000/svg';

const workspaceEl = document.getElementById('workspace')!;
const agentDotsEl = document.getElementById('agent-dots')!;
const agentsUpdatedEl = document.getElementById('agents-updated')!;
const modeBadgeEl = document.getElementById('mode-badge')!;
const newChatBtn = document.getElementById('new-chat') as HTMLButtonElement;
const settingsToggleBtn = document.getElementById('settings-toggle') as HTMLButtonElement;
const settingsDrawer = document.getElementById('settings-drawer')!;
const settingsCloseBtn = document.getElementById('settings-close') as HTMLButtonElement;
const detectBtn = document.getElementById('detect') as HTMLButtonElement;
const agentsListEl = document.getElementById('agents')!;
const sandboxSelect = document.getElementById('setting-sandbox') as HTMLSelectElement;
const worktreesCheck = document.getElementById('setting-worktrees') as HTMLInputElement;
const scopeCheck = document.getElementById('setting-scope') as HTMLInputElement;
const customModelInput = document.getElementById('setting-custom-model') as HTMLInputElement;
const roundsSelect = document.getElementById('setting-rounds') as HTMLSelectElement;
const concurrencyInput = document.getElementById('setting-concurrency') as HTMLInputElement;
const idleInput = document.getElementById('setting-idle') as HTMLInputElement;

const timelineEl = document.getElementById('timeline')!;
const emptyStateEl = document.getElementById('empty-state')!;
const modeAutoBtn = document.getElementById('mode-auto') as HTMLButtonElement;
const modeSingleBtn = document.getElementById('mode-single') as HTMLButtonElement;
const modeParallelBtn = document.getElementById('mode-parallel') as HTMLButtonElement;
const modeAgoraBtn = document.getElementById('mode-agora') as HTMLButtonElement;
const statusEl = document.getElementById('status')!;
const promptEl = document.getElementById('prompt') as HTMLTextAreaElement;
const modelSelect = document.getElementById('model-select') as HTMLSelectElement;
const effortSelect = document.getElementById('effort-select') as HTMLSelectElement;
const sendStopBtn = document.getElementById('send-stop') as HTMLButtonElement;
const iconSendEl = document.getElementById('icon-send')!;
const iconStopEl = document.getElementById('icon-stop')!;

const waiting = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>();
let sequence = 0;
let connected = false;
let busy = false;
let runId: string | undefined;
let activeMode: TurnMode = 'auto';
let activeSessionId: string | null = null;
let earlyEvents: TaskEvent[] = [];
let activeView: ActiveRunView | null = null;

function request<T>(method: string, params: unknown = {}): Promise<T> {
  const id = ++sequence;
  return new Promise((resolve, reject) => {
    waiting.set(id, { resolve: value => resolve(value as T), reject });
    window.orchestraHost.postMessage({ id, method, params });
  });
}

function currentSandbox(): SandboxMode {
  return sandboxSelect.value === 'workspace-write' ? 'workspace-write' : 'read-only';
}

function currentEffort(): EffortLevel | null {
  const value = effortSelect.value;
  if (value === 'low' || value === 'medium' || value === 'high' || value === 'max') return value;
  return null;
}

function selectedAgentAndModel(): { agent: string | null; model: string | null } {
  const raw = modelSelect.value;
  const custom = customModelInput.value.trim() || null;
  if (!raw) return { agent: null, model: custom };
  const idx = raw.indexOf('::');
  if (idx === -1) return { agent: raw, model: custom };
  const agent = raw.slice(0, idx) || null;
  const model = raw.slice(idx + 2) || custom;
  return { agent, model };
}

function shortProviderLabel(agent: AgentSummary): string {
  if (agent.agent === 'codex') return 'Codex';
  if (agent.agent === 'claude') return 'Claude';
  if (agent.agent === 'antigravity') return 'Agy';
  return agent.display_name;
}

function formatAgentState(agent: AgentSummary): string {
  if (!agent.installed) return 'CLI no instalada';
  if (agent.authenticated) return 'Sesión iniciada';
  if (agent.auth_status === 'unknown') return 'Instalado · por comprobar';
  return 'Sin sesión';
}

function updateBadge(): void {
  if (activeMode === 'agora') {
    modeBadgeEl.textContent = 'Ágora · Solo lectura';
    modeBadgeEl.className = 'badge';
  } else if (currentSandbox() === 'workspace-write') {
    modeBadgeEl.textContent = 'Permitir cambios';
    modeBadgeEl.className = 'badge write';
  } else {
    modeBadgeEl.textContent = 'Solo lectura';
    modeBadgeEl.className = 'badge';
  }
}

function setMode(mode: TurnMode): void {
  activeMode = mode;
  const map: Array<[HTMLButtonElement, TurnMode]> = [
    [modeAutoBtn, 'auto'],
    [modeSingleBtn, 'single'],
    [modeParallelBtn, 'parallel'],
    [modeAgoraBtn, 'agora'],
  ];
  for (const [btn, value] of map) {
    const active = value === mode;
    btn.className = active ? 'mode-pill active' : 'mode-pill';
    btn.setAttribute('aria-selected', active ? 'true' : 'false');
  }
  promptEl.placeholder =
    mode === 'agora'
      ? 'Debate en Ágora usando el contexto actual del chat (siempre solo lectura)…'
      : mode === 'parallel'
        ? 'Describe el objetivo para dividirlo en hilos y nodos en paralelo…'
        : mode === 'single'
          ? 'Escribe tu mensaje para 1 agente… (Enter para enviar)'
          : 'Escribe tu mensaje… (Auto escala a grafo multiagente cuando conviene)';
  updateBadge();
  controls();
}

function toggleSettings(open?: boolean): void {
  const next = open ?? settingsDrawer.hidden;
  settingsDrawer.hidden = !next;
  settingsToggleBtn.setAttribute('aria-expanded', next ? 'true' : 'false');
  if (next && connected && !busy) {
    void detectAgents();
  }
}

function controls(): void {
  const running = Boolean(runId);
  promptEl.disabled = !connected;
  modelSelect.disabled = !connected || busy;
  effortSelect.disabled = !connected || busy;
  detectBtn.disabled = !connected || busy;
  newChatBtn.disabled = !connected || busy;

  iconSendEl.hidden = running;
  iconStopEl.hidden = !running;
  sendStopBtn.className = running ? 'send-btn running' : 'send-btn';
  sendStopBtn.setAttribute('title', running ? 'Detener' : 'Enviar');
  sendStopBtn.setAttribute('aria-label', running ? 'Detener' : 'Enviar');
  sendStopBtn.disabled = running ? !connected : (!connected || busy || !promptEl.value.trim());
}

function scrollTimeline(): void {
  if (typeof timelineEl.scrollTop === 'number' && typeof timelineEl.scrollHeight === 'number') {
    timelineEl.scrollTop = timelineEl.scrollHeight;
  }
}

function modeLabel(mode: TurnMode): string {
  if (mode === 'agora') return 'Ágora';
  if (mode === 'parallel') return 'Paralelo';
  if (mode === 'single') return '1 agente';
  return 'Auto';
}

function appendUserMessage(text: string, mode: TurnMode): void {
  emptyStateEl.hidden = true;
  const wrapper = document.createElement('article');
  wrapper.className = 'msg user';
  const meta = document.createElement('div');
  meta.className = 'msg-meta';
  const tag = document.createElement('span');
  tag.className = 'msg-tag';
  tag.textContent = modeLabel(mode);
  meta.append(tag);
  const bubble = document.createElement('div');
  bubble.className = 'bubble';
  const p = document.createElement('p');
  p.className = 'bubble-text';
  p.textContent = text;
  bubble.append(p);
  wrapper.append(meta, bubble);
  timelineEl.append(wrapper);
  scrollTimeline();
}

function appendAssistantCard(mode: TurnMode, initialText: string): ActiveRunView {
  emptyStateEl.hidden = true;
  const wrapper = document.createElement('article');
  wrapper.className = 'msg assistant';

  const meta = document.createElement('div');
  meta.className = 'msg-meta';
  const tagEl = document.createElement('span');
  tagEl.className = 'msg-tag';
  tagEl.textContent =
    mode === 'agora' ? 'Síntesis · Ágora' : mode === 'parallel' ? 'Grafo · Multiagente' : 'Orchestra';
  meta.append(tagEl);

  const bubble = document.createElement('div');
  bubble.className = 'bubble';

  const bodyText = document.createElement('p');
  bodyText.className = 'bubble-text';
  bodyText.textContent = initialText;
  bubble.append(bodyText);

  wrapper.append(meta, bubble);
  timelineEl.append(wrapper);
  scrollTimeline();

  return { mode, bubble, bodyText, tagEl };
}

function appendDebateAction(view: ActiveRunView, responseText: string): void {
  if (!responseText.trim()) return;
  const actions = document.createElement('div');
  actions.className = 'msg-actions';
  const debateBtn = document.createElement('button');
  debateBtn.type = 'button';
  debateBtn.className = 'ghost-btn';
  debateBtn.textContent = 'Debatir en Ágora';
  debateBtn.addEventListener('click', () => {
    if (busy || !connected) return;
    const excerpt = responseText.length > 2400 ? `${responseText.slice(0, 2400)}…` : responseText;
    void runTurn('agora', `Debate y contrasta esta respuesta anterior:\n\n${excerpt}`);
  });
  actions.append(debateBtn);
  view.bubble.append(actions);
}

function renderAgoraDetails(
  view: ActiveRunView,
  synthesis: string,
  participants: string[],
  moderator: string | null,
  rounds: AgoraRoundSummary[],
): void {
  view.bodyText.textContent = synthesis;

  const details = document.createElement('details');
  details.className = 'agora-details';
  const summary = document.createElement('summary');
  const modLabel = moderator ? ` · moderador: ${moderator}` : '';
  summary.textContent = `Ver debate (${rounds.length} rondas · ${participants.join(', ')}${modLabel})`;
  details.append(summary);

  for (const round of rounds) {
    const roundBox = document.createElement('div');
    roundBox.className = 'agora-round';
    const roundTitle = document.createElement('div');
    roundTitle.className = 'agora-round-title';
    roundTitle.textContent = `Ronda ${round.round} (${round.kind})`;
    roundBox.append(roundTitle);

    for (const turn of round.contributions) {
      const turnEl = document.createElement('div');
      turnEl.className = 'agora-turn';
      const head = document.createElement('div');
      head.className = 'agora-turn-head';
      head.textContent = `${turn.agent} · ${turn.succeeded ? 'ok' : 'error'} · ${turn.duration_ms} ms`;
      const textEl = document.createElement('p');
      textEl.className = 'bubble-text';
      textEl.textContent = turn.succeeded ? turn.response : (turn.error ?? 'Error en intervención');
      turnEl.append(head, textEl);
      roundBox.append(turnEl);
    }
    details.append(roundBox);
  }

  const actions = document.createElement('div');
  actions.className = 'agora-actions';
  const carryBtn = document.createElement('button');
  carryBtn.type = 'button';
  carryBtn.className = 'ghost-btn';
  carryBtn.textContent = 'Implementar en paralelo';
  carryBtn.addEventListener('click', () => {
    setMode('parallel');
    promptEl.value = 'Implementa el consenso de Ágora definido en esta conversación.';
    controls();
    if (typeof promptEl.focus === 'function') promptEl.focus();
  });
  actions.append(carryBtn);

  view.bubble.append(details, actions);
  scrollTimeline();
}

function initGraphView(view: ActiveRunView, goal: string, nodes: GraphNodeSummary[]): void {
  view.tagEl.textContent = 'Grafo · Multiagente';
  view.bubble.replaceChildren();

  const header = document.createElement('div');
  header.className = 'graph-header';
  const goalEl = document.createElement('span');
  goalEl.className = 'graph-goal';
  goalEl.textContent = goal;
  header.append(goalEl);

  const canvasWrap = document.createElement('div');
  canvasWrap.className = 'graph-canvas-wrap';

  const inspector = document.createElement('div');
  inspector.className = 'node-inspector';
  inspector.hidden = true;

  view.bubble.append(header, canvasWrap, inspector);

  const map = new Map<string, GraphNodeRuntime>();
  const order: string[] = [];
  for (const node of nodes) {
    map.set(node.id, {
      ...node,
      state: 'pending',
      agent: null,
      output: '',
      error: null,
      worktree: null,
      result_commit: null,
    });
    order.push(node.id);
  }

  view.graph = {
    goalEl,
    canvasWrap,
    inspector,
    nodes: map,
    order,
    selectedId: order[0] ?? null,
  };

  renderGraphSvg(view);
  renderNodeInspector(view);
  scrollTimeline();
}

function svgEl(tag: string, attrs: Record<string, string | number>): SVGElement {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    el.setAttribute(k, String(v));
  }
  return el;
}

function stateGlyph(state: string): string {
  if (state === 'completed') return '✓';
  if (state === 'failed') return '✕';
  if (state === 'running') return '●';
  if (state === 'cancelled') return '■';
  return '○';
}

function shortText(value: string, max: number): string {
  return value.length > max ? `${value.slice(0, max - 1)}…` : value;
}

function renderGraphSvg(view: ActiveRunView): void {
  const graph = view.graph;
  if (!graph) return;

  const waves = new Map<number, GraphNodeRuntime[]>();
  let maxWave = 0;
  for (const id of graph.order) {
    const node = graph.nodes.get(id);
    if (!node) continue;
    maxWave = Math.max(maxWave, node.wave);
    const list = waves.get(node.wave) ?? [];
    list.push(node);
    waves.set(node.wave, list);
  }

  const nodeW = 168;
  const nodeH = 56;
  const colGap = 56;
  const rowGap = 20;
  const padX = 18;
  const padY = 18;

  let maxRows = 1;
  for (const list of waves.values()) maxRows = Math.max(maxRows, list.length);

  const width = padX * 2 + (maxWave + 1) * nodeW + maxWave * colGap;
  const height = padY * 2 + maxRows * nodeH + Math.max(0, maxRows - 1) * rowGap;

  const positions = new Map<string, { x: number; y: number }>();
  for (let w = 0; w <= maxWave; w++) {
    const list = waves.get(w) ?? [];
    const colHeight = list.length * nodeH + Math.max(0, list.length - 1) * rowGap;
    const startY = Math.max(padY, (height - colHeight) / 2);
    list.forEach((node, idx) => {
      positions.set(node.id, {
        x: padX + w * (nodeW + colGap),
        y: startY + idx * (nodeH + rowGap),
      });
    });
  }

  const svg = svgEl('svg', {
    class: 'dag-svg',
    viewBox: `0 0 ${width} ${height}`,
    width,
    height,
    role: 'img',
    'aria-label': 'Grafo de hilos y nodos de ejecución multiagente',
  });

  for (const id of graph.order) {
    const target = graph.nodes.get(id);
    const to = positions.get(id);
    if (!target || !to) continue;
    for (const depId of target.dependencies) {
      const source = graph.nodes.get(depId);
      const from = positions.get(depId);
      if (!source || !from) continue;
      const x1 = from.x + nodeW;
      const y1 = from.y + nodeH / 2;
      const x2 = to.x;
      const y2 = to.y + nodeH / 2;
      const midX = (x1 + x2) / 2;
      const edgeClass =
        target.state === 'running'
          ? 'dag-edge active'
          : source.state === 'completed'
            ? 'dag-edge done'
            : 'dag-edge';
      svg.append(
        svgEl('path', {
          class: edgeClass,
          d: `M ${x1} ${y1} C ${midX} ${y1}, ${midX} ${y2}, ${x2} ${y2}`,
        }),
      );
    }
  }

  for (const id of graph.order) {
    const node = graph.nodes.get(id);
    const pos = positions.get(id);
    if (!node || !pos) continue;
    const isSelected = graph.selectedId === node.id;
    const group = svgEl('g', {
      class: `dag-node ${node.state}${isSelected ? ' selected' : ''}`,
      transform: `translate(${pos.x}, ${pos.y})`,
      'data-node-id': node.id,
      tabindex: '0',
      role: 'button',
      'aria-label': `${node.title} (${node.state})`,
    });
    group.append(svgEl('rect', { x: 0, y: 0, width: nodeW, height: nodeH }));

    const title = svgEl('text', { x: 12, y: 22, class: 'node-title' });
    title.textContent = shortText(node.title, 20);
    group.append(title);

    const badge = svgEl('text', { x: nodeW - 20, y: 22, class: 'node-badge' });
    badge.textContent = stateGlyph(node.state);
    group.append(badge);

    const sub = svgEl('text', { x: 12, y: 42, class: 'node-sub' });
    const agentPart = node.agent ?? `oleada ${node.wave + 1}`;
    const filesPart = node.affected_files.length ? ` · ${node.affected_files.length} arch.` : '';
    sub.textContent = shortText(`${agentPart}${filesPart}`, 24);
    group.append(sub);

    group.addEventListener('click', () => {
      graph.selectedId = node.id;
      renderGraphSvg(view);
      renderNodeInspector(view);
    });
    svg.append(group);
  }

  graph.canvasWrap.replaceChildren(svg);
}

function renderNodeInspector(view: ActiveRunView): void {
  const graph = view.graph;
  if (!graph || !graph.selectedId) return;
  const node = graph.nodes.get(graph.selectedId);
  if (!node) return;

  graph.inspector.hidden = false;
  graph.inspector.replaceChildren();

  const head = document.createElement('div');
  head.className = 'inspector-head';
  const title = document.createElement('span');
  title.className = 'inspector-title';
  title.textContent = `${node.title} (${node.id})`;
  const state = document.createElement('span');
  state.className = 'msg-tag';
  state.textContent = node.state;
  head.append(title, state);

  const meta = document.createElement('div');
  meta.className = 'inspector-meta';
  const deps = node.dependencies.length ? `Depende de: ${node.dependencies.join(', ')}` : 'Nodo raíz';
  const ag = node.agent ? ` · Agente: ${node.agent}` : '';
  meta.textContent = `${deps}${ag}`;

  graph.inspector.append(head, meta);

  if (node.affected_files.length) {
    const files = document.createElement('div');
    files.className = 'inspector-files';
    files.textContent = `Archivos: ${node.affected_files.join(', ')}`;
    graph.inspector.append(files);
  }

  const out = document.createElement('pre');
  out.className = 'inspector-output';
  out.textContent = node.error
    ? `Error: ${node.error}`
    : node.output || (node.state === 'pending' ? 'En espera de dependencias…' : 'Ejecutando…');
  graph.inspector.append(out);

  const applyTarget = node.result_commit || node.worktree;
  if (applyTarget) {
    const actions = document.createElement('div');
    actions.className = 'inspector-actions';
    const applyStatus = document.createElement('span');
    applyStatus.className = 'apply-status';
    applyStatus.textContent = node.result_commit
      ? `Commit aislado: ${node.result_commit.slice(0, 8)}`
      : `Worktree: ${node.worktree}`;

    const applyBtn = document.createElement('button');
    applyBtn.type = 'button';
    applyBtn.className = 'primary-btn';
    applyBtn.textContent = 'Aplicar al proyecto';
    applyBtn.addEventListener('click', () => {
      applyBtn.disabled = true;
      applyStatus.textContent = 'Aplicando cambios…';
      void request<WorktreeApplied>('worktrees/apply', { target: applyTarget })
        .then(res => {
          applyStatus.textContent = `Aplicado (${res.applied_sha.slice(0, 8)})`;
        })
        .catch(err => {
          applyBtn.disabled = false;
          applyStatus.textContent = String(err);
        });
    });

    actions.append(applyStatus, applyBtn);
    graph.inspector.append(actions);
  }
}

function triggerProviderAction(action: 'install' | 'login', agent: AgentSummary): void {
  window.orchestraHost.postMessage({ type: 'provider-action', action, agent: agent.agent });
  statusEl.textContent =
    action === 'install'
      ? `Abriendo instalador oficial de ${agent.display_name} en terminal…`
      : `Abriendo login oficial de ${agent.display_name} en terminal…`;
}

async function detectAgents(): Promise<void> {
  busy = true;
  controls();
  statusEl.textContent = 'Detectando agentes…';
  agentsUpdatedEl.textContent = 'Comprobando…';
  try {
    const result = await request<AgentSummary[]>('agents/list');
    agentsListEl.replaceChildren();
    agentDotsEl.replaceChildren();
    const prevSelection = modelSelect.value;
    modelSelect.replaceChildren(new Option('Modelo: Auto', ''));

    for (const agent of result) {
      const stateText = formatAgentState(agent);
      const dotClass = !agent.installed
        ? 'agent-dot'
        : agent.authenticated
          ? 'agent-dot ok'
          : 'agent-dot warn';

      // Settings row with version + real status + Install / Login buttons
      const item = document.createElement('li');
      const main = document.createElement('div');
      main.className = 'agent-row-main';
      const name = document.createElement('span');
      name.className = 'agent-row-name';
      name.textContent = agent.display_name;
      const meta = document.createElement('span');
      meta.className = 'agent-row-meta';
      meta.textContent = agent.version ? `${stateText} · ${agent.version}` : stateText;
      main.append(name, meta);

      const rowActions = document.createElement('div');
      rowActions.className = 'agent-row-actions';
      if (!agent.installed) {
        const installBtn = document.createElement('button');
        installBtn.type = 'button';
        installBtn.className = 'mini-btn install';
        installBtn.textContent = 'Instalar';
        installBtn.setAttribute('data-install-agent', agent.agent);
        installBtn.addEventListener('click', () => triggerProviderAction('install', agent));
        rowActions.append(installBtn);
      } else if (!agent.authenticated) {
        const loginBtn = document.createElement('button');
        loginBtn.type = 'button';
        loginBtn.className = 'mini-btn';
        loginBtn.textContent = 'Login';
        loginBtn.setAttribute('data-login-agent', agent.agent);
        loginBtn.addEventListener('click', () => triggerProviderAction('login', agent));
        rowActions.append(loginBtn);
      }
      item.append(main, rowActions);
      agentsListEl.append(item);

      // Labeled real status pill in top bar (click opens Settings)
      const pill = document.createElement('button');
      pill.type = 'button';
      pill.className = 'agent-pill';
      const versionPart = agent.version ? ` (${agent.version})` : '';
      pill.setAttribute('title', `${agent.display_name}${versionPart} — ${stateText}. Clic para configurar.`);
      const dot = document.createElement('span');
      dot.className = dotClass;
      const label = document.createElement('span');
      label.textContent = shortProviderLabel(agent);
      pill.append(dot, label);
      pill.addEventListener('click', () => toggleSettings(true));
      agentDotsEl.append(pill);

      if (agent.installed && agent.auth_status !== 'unauthenticated') {
        modelSelect.add(new Option(`${agent.display_name} · Auto`, `${agent.agent}::`));
        for (const model of agent.known_models ?? []) {
          modelSelect.add(new Option(`${agent.display_name} · ${model}`, `${agent.agent}::${model}`));
        }
      }
    }

    if (!result.length) {
      agentsListEl.textContent = 'No hay proveedores registrados.';
    }
    if (Array.from(modelSelect.options).some(opt => opt.value === prevSelection)) {
      modelSelect.value = prevSelection;
    }
    const now = new Date();
    const hh = String(now.getHours()).padStart(2, '0');
    const mm = String(now.getMinutes()).padStart(2, '0');
    const ss = String(now.getSeconds()).padStart(2, '0');
    agentsUpdatedEl.textContent = `Actualizado ${hh}:${mm}:${ss}`;
    statusEl.textContent = 'Listo';
  } catch (error) {
    agentsUpdatedEl.textContent = 'Error al comprobar';
    statusEl.textContent = String(error);
  } finally {
    busy = false;
    controls();
  }
}

async function runTurn(mode: TurnMode, text: string): Promise<void> {
  if (!connected || busy || !text.trim()) return;

  const { agent, model } = selectedAgentAndModel();
  const effort = currentEffort();
  const sandbox = currentSandbox();
  const maxConcurrency = Number.parseInt(concurrencyInput.value, 10) || 3;
  const idleTimeout = Number.parseInt(idleInput.value, 10) || 60;

  busy = true;
  earlyEvents = [];
  appendUserMessage(text, mode);
  activeView = appendAssistantCard(
    mode,
    mode === 'agora'
      ? 'Deliberando en Ágora con el contexto del chat (solo lectura)…'
      : mode === 'parallel'
        ? 'Planificando grafo multiagente…'
        : '',
  );
  statusEl.textContent = mode === 'agora' ? 'Deliberando…' : mode === 'parallel' ? 'Planificando…' : 'Iniciando…';
  controls();

  try {
    let started: TaskStarted;
    if (mode === 'agora') {
      const rounds = Number.parseInt(roundsSelect.value, 10) || 2;
      started = await request<TaskStarted>('agora/start', {
        prompt: text,
        rounds,
        moderator: agent,
        effort,
        session_id: activeSessionId,
      });
    } else {
      const executionMode: ExecutionMode = mode;
      started = await request<TaskStarted>('tasks/start', {
        prompt: text,
        agent,
        model,
        effort,
        session_id: activeSessionId,
        sandbox,
        mode: executionMode,
        use_worktrees: worktreesCheck.checked,
        max_concurrency: maxConcurrency,
        idle_timeout_secs: idleTimeout,
        enforce_file_scope: scopeCheck.checked,
      });
    }

    runId = started.run_id;
    statusEl.textContent = mode === 'agora' ? 'Deliberando…' : 'Ejecutando…';
    for (const event of earlyEvents) taskEvent(event);
    earlyEvents = [];
  } catch (error) {
    busy = false;
    runId = undefined;
    if (activeView) activeView.bodyText.textContent = `Error: ${String(error)}`;
    statusEl.textContent = String(error);
  }
  controls();
}

async function startActiveMode(): Promise<void> {
  const text = promptEl.value.trim();
  if (!connected || busy || !text) return;
  promptEl.value = '';
  await runTurn(activeMode, text);
}

function cancelActiveRun(): void {
  if (!runId) return;
  sendStopBtn.disabled = true;
  statusEl.textContent = 'Deteniendo…';
  void request('tasks/cancel', { run_id: runId }).catch(error => {
    statusEl.textContent = String(error);
    controls();
  });
}

function taskEvent(event: TaskEvent): void {
  if (!runId && busy) {
    earlyEvents.push(event);
    return;
  }
  if (event.run_id !== runId) return;

  if (event.type === 'text') {
    if (activeView && !activeView.graph) {
      activeView.bodyText.textContent = event.delta
        ? activeView.bodyText.textContent + event.text
        : event.text;
      scrollTimeline();
    }
    return;
  }

  if (event.type === 'status') {
    statusEl.textContent = event.message;
    return;
  }

  if (event.type === 'agora_completed') {
    if (activeView) {
      renderAgoraDetails(activeView, event.synthesis, event.participants, event.moderator, event.rounds);
    }
    return;
  }

  if (event.type === 'graph_started') {
    if (activeView) {
      initGraphView(activeView, event.goal, event.nodes);
    }
    return;
  }

  if (event.type === 'graph_node_updated') {
    if (activeView && activeView.graph) {
      const node = activeView.graph.nodes.get(event.node_id);
      if (node) {
        node.state = event.state;
        if (event.agent) node.agent = event.agent;
        if (event.delta) node.output += event.delta;
        if (event.output !== null) node.output = event.output;
        if (event.error !== null) node.error = event.error;
        if (event.worktree !== null) node.worktree = event.worktree;
        if (event.result_commit !== null) node.result_commit = event.result_commit;
        renderGraphSvg(activeView);
        if (activeView.graph.selectedId === node.id) {
          renderNodeInspector(activeView);
        }
      }
    }
    return;
  }

  // finished — share session_id across Chat (Auto/Single/Parallel) and Ágora!
  if (event.session_id) {
    activeSessionId = event.session_id;
  }
  if (activeView && activeView.mode !== 'agora' && !activeView.graph) {
    if (event.text !== null) {
      activeView.bodyText.textContent = event.text;
    }
    if (!event.error && activeView.bodyText.textContent.trim()) {
      appendDebateAction(activeView, activeView.bodyText.textContent);
    } else if (event.error) {
      activeView.bodyText.textContent = `Error: ${event.error}`;
    }
  } else if (activeView && event.error && !activeView.graph) {
    activeView.bodyText.textContent = `Error: ${event.error}`;
  }
  statusEl.textContent = event.error ?? 'Completado';
  busy = false;
  runId = undefined;
  controls();
  scrollTimeline();
}

window.orchestraHost.subscribe((incoming: unknown) => {
  if (!incoming || typeof incoming !== 'object') return;
  const message = incoming as Record<string, unknown>;
  if (message.type === 'ready') {
    connected = true;
    workspaceEl.textContent = String(message.workspace);
    updateBadge();
    void detectAgents();
  } else if (message.type === 'refresh-agents') {
    if (connected && !busy) void detectAgents();
  } else if (message.type === 'response' && typeof message.id === 'number') {
    const pending = waiting.get(message.id);
    if (!pending) return;
    waiting.delete(message.id);
    if (typeof message.error === 'string') pending.reject(new Error(message.error));
    else pending.resolve(message.result);
  } else if (message.type === 'task') {
    taskEvent(message.params as TaskEvent);
  } else if (message.type === 'disconnected') {
    connected = false;
    busy = false;
    runId = undefined;
    for (const pending of waiting.values()) pending.reject(new Error(String(message.message)));
    waiting.clear();
    statusEl.textContent = String(message.message);
    controls();
  }
});

modeAutoBtn.addEventListener('click', () => setMode('auto'));
modeSingleBtn.addEventListener('click', () => setMode('single'));
modeParallelBtn.addEventListener('click', () => setMode('parallel'));
modeAgoraBtn.addEventListener('click', () => setMode('agora'));
settingsToggleBtn.addEventListener('click', () => toggleSettings());
settingsCloseBtn.addEventListener('click', () => toggleSettings(false));
sandboxSelect.addEventListener('change', () => updateBadge());
detectBtn.addEventListener('click', () => { void detectAgents(); });
newChatBtn.addEventListener('click', () => {
  if (busy) return;
  activeSessionId = null;
  activeView = null;
  timelineEl.replaceChildren(emptyStateEl);
  emptyStateEl.hidden = false;
  statusEl.textContent = 'Nueva conversación';
});
sendStopBtn.addEventListener('click', () => {
  if (runId) cancelActiveRun();
  else void startActiveMode();
});
promptEl.addEventListener('input', controls);
promptEl.addEventListener('keydown', event => {
  if (event.key === 'Enter' && (!event.shiftKey || event.ctrlKey || event.metaKey)) {
    event.preventDefault();
    if (!runId) void startActiveMode();
  }
});

window.orchestraHost.postMessage({ type: 'ready' });
