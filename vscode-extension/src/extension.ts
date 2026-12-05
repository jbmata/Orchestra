import * as vscode from 'vscode';
import { randomBytes } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import * as path from 'node:path';
import { OrchestraClient } from './client';

const ALLOWED_METHODS = [
  'agents/list',
  'tasks/start',
  'tasks/cancel',
  'agora/start',
  'plan/start',
  'worktrees/apply',
];

const PROVIDER_LABELS: Record<string, string> = {
  codex: 'Codex CLI',
  claude: 'Claude Code CLI',
  antigravity: 'Antigravity CLI',
};

const LOGIN_COMMANDS: Record<string, string> = {
  codex: 'codex login',
  claude: 'claude auth login',
  antigravity: 'agy',
};

function runProviderTerminalAction(
  context: vscode.ExtensionContext,
  webview: vscode.Webview,
  action: string,
  agent: string,
): void {
  if (!(agent in PROVIDER_LABELS)) return;
  const label = PROVIDER_LABELS[agent];

  if (action === 'install') {
    const scriptPath = context.asAbsolutePath(path.join('bin', 'Install-Provider.ps1'));
    if (process.platform !== 'win32' || !existsSync(scriptPath)) {
      void vscode.window.showWarningMessage(
        `No se encontró el instalador integrado para ${label}. Instálalo manualmente desde su CLI oficial.`,
      );
      return;
    }
    const terminal = vscode.window.createTerminal({
      name: `Orchestra · Instalar ${label}`,
      shellPath: 'powershell.exe',
      shellArgs: ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', scriptPath, '-Provider', agent],
    });
    terminal.show(true);
    const sub = vscode.window.onDidCloseTerminal(closed => {
      if (closed === terminal) {
        sub.dispose();
        void webview.postMessage({ type: 'refresh-agents' });
      }
    });
    return;
  }

  if (action === 'login') {
    const command = LOGIN_COMMANDS[agent];
    const terminal = vscode.window.createTerminal({ name: `Orchestra · Login ${label}` });
    terminal.show(true);
    terminal.sendText(command, true);
    const sub = vscode.window.onDidCloseTerminal(closed => {
      if (closed === terminal) {
        sub.dispose();
        void webview.postMessage({ type: 'refresh-agents' });
      }
    });
  }
}

let activePanel: vscode.WebviewPanel | undefined;

function resolveServerExecutable(context: vscode.ExtensionContext): string | undefined {
  const configured = vscode.workspace.getConfiguration('orchestra').get<string>('serverPath', '');
  const executable = configured || context.asAbsolutePath(
    path.join('bin', process.platform === 'win32' ? 'orchestra-server.exe' : 'orchestra-server'),
  );
  if (!path.isAbsolute(executable) || !existsSync(executable)) return undefined;
  return executable;
}

function renderPanelHtml(context: vscode.ExtensionContext, webview: vscode.Webview): string {
  const nonce = randomBytes(24).toString('hex');
  const resource = (...parts: string[]) =>
    webview.asWebviewUri(vscode.Uri.joinPath(context.extensionUri, ...parts)).toString();
  let html = readFileSync(context.asAbsolutePath('out/ui/panel.html'), 'utf8');
  const replacements: Record<string, string> = {
    '{{cspSource}}': webview.cspSource,
    '{{nonce}}': nonce,
    '{{styleUri}}': resource('out', 'ui', 'panel.css'),
    '{{bridgeUri}}': resource('media', 'vscode-bridge.js'),
    '{{panelUri}}': resource('out', 'ui', 'panel.js'),
  };
  for (const [key, value] of Object.entries(replacements)) html = html.replaceAll(key, value);
  return html;
}

function renderNoticeHtml(message: string): string {
  const escaped = message.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
  return `<!doctype html><html lang="es"><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline';"></head><body style="font-family:var(--vscode-font-family,system-ui,sans-serif);color:var(--vscode-editor-foreground);background:var(--vscode-sideBar-background);padding:16px;font-size:13px;line-height:1.5;"><p>${escaped}</p></body></html>`;
}

function attachOrchestraWebview(
  context: vscode.ExtensionContext,
  webview: vscode.Webview,
  executable: string,
  workspacePath: string,
  log: vscode.OutputChannel,
): vscode.Disposable {
  const client = new OrchestraClient(executable, workspacePath, text => log.append(text));
  let initialized: Promise<unknown> | undefined;
  client.on('task', params => { void webview.postMessage({ type: 'task', params }); });
  client.on('disconnected', message => { void webview.postMessage({ type: 'disconnected', message }); });

  const messages = webview.onDidReceiveMessage(async (message: unknown) => {
    if (!message || typeof message !== 'object') return;
    const incoming = message as Record<string, unknown>;
    if (incoming.type === 'ready') {
      try {
        initialized ??= client.initialize();
        await initialized;
        await webview.postMessage({ type: 'ready', workspace: workspacePath });
      } catch (error) {
        await webview.postMessage({ type: 'disconnected', message: errorMessage(error) });
      }
      return;
    }
    if (incoming.type === 'provider-action' && typeof incoming.action === 'string' && typeof incoming.agent === 'string') {
      if (!vscode.workspace.isTrusted) return;
      runProviderTerminalAction(context, webview, incoming.action, incoming.agent);
      return;
    }
    if (!Number.isSafeInteger(incoming.id) || typeof incoming.method !== 'string') return;
    try {
      if (!vscode.workspace.isTrusted) throw new Error('El proyecto no es de confianza');
      if (!initialized) throw new Error('El motor no está inicializado');
      await initialized;
      if (!ALLOWED_METHODS.includes(incoming.method)) throw new Error('Operación no permitida');
      const result = await client.request(incoming.method, incoming.params);
      await webview.postMessage({ type: 'response', id: incoming.id, result });
    } catch (error) {
      await webview.postMessage({ type: 'response', id: incoming.id, error: errorMessage(error) });
    }
  });

  webview.html = renderPanelHtml(context, webview);
  return { dispose: () => { messages.dispose(); client.dispose(); } };
}

class OrchestraSidebarProvider implements vscode.WebviewViewProvider {
  constructor(
    private readonly context: vscode.ExtensionContext,
    private readonly log: vscode.OutputChannel,
  ) {}

  resolveWebviewView(webviewView: vscode.WebviewView): void {
    webviewView.webview.options = {
      enableScripts: true,
      localResourceRoots: [
        vscode.Uri.joinPath(this.context.extensionUri, 'out/ui'),
        vscode.Uri.joinPath(this.context.extensionUri, 'media'),
      ],
    };

    if (!vscode.workspace.isTrusted) {
      webviewView.webview.html = renderNoticeHtml('Confía en el proyecto antes de iniciar agentes de Orchestra.');
      return;
    }
    const folders = vscode.workspace.workspaceFolders?.filter(folder => folder.uri.scheme === 'file') ?? [];
    if (!folders.length) {
      webviewView.webview.html = renderNoticeHtml('Abre una carpeta local en VS Code para usar Orchestra.');
      return;
    }
    const executable = resolveServerExecutable(this.context);
    if (!executable) {
      webviewView.webview.html = renderNoticeHtml(
        'No se encuentra orchestra-server. Configura Orchestra: Server Path o compila el paquete con npm run package.',
      );
      return;
    }

    const session = attachOrchestraWebview(
      this.context,
      webviewView.webview,
      executable,
      folders[0].uri.fsPath,
      this.log,
    );
    webviewView.onDidDispose(() => session.dispose());
  }
}

export function activate(context: vscode.ExtensionContext): void {
  const log = vscode.window.createOutputChannel('Orchestra');
  const sidebar = new OrchestraSidebarProvider(context, log);

  context.subscriptions.push(
    log,
    vscode.window.registerWebviewViewProvider('orchestra.sidebar', sidebar, {
      webviewOptions: { retainContextWhenHidden: true },
    }),
    vscode.commands.registerCommand('orchestra.open', async () => {
      if (!vscode.workspace.isTrusted) {
        await vscode.window.showWarningMessage('Confía en el proyecto antes de iniciar agentes de Orchestra.');
        return;
      }
      if (activePanel) { activePanel.reveal(); return; }
      const folders = vscode.workspace.workspaceFolders?.filter(folder => folder.uri.scheme === 'file') ?? [];
      const folder = folders.length === 1 ? folders[0] : await vscode.window.showWorkspaceFolderPick();
      if (!folder || folder.uri.scheme !== 'file') {
        await vscode.window.showInformationMessage('Abre una carpeta local para usar Orchestra.');
        return;
      }
      const executable = resolveServerExecutable(context);
      if (!executable) {
        await vscode.window.showErrorMessage('No se encuentra orchestra-server. Configura Orchestra: Server Path o compila el paquete con npm run package.');
        return;
      }

      const panel = vscode.window.createWebviewPanel('orchestra', 'Orchestra', vscode.ViewColumn.Beside, {
        enableScripts: true,
        retainContextWhenHidden: true,
        localResourceRoots: [
          vscode.Uri.joinPath(context.extensionUri, 'out/ui'),
          vscode.Uri.joinPath(context.extensionUri, 'media'),
        ],
      });
      panel.iconPath = vscode.Uri.joinPath(context.extensionUri, 'media', 'orchestra-logo.svg');
      activePanel = panel;
      const session = attachOrchestraWebview(context, panel.webview, executable, folder.uri.fsPath, log);
      panel.onDidDispose(() => { session.dispose(); activePanel = undefined; });
      context.subscriptions.push(panel);
    }),
  );
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function deactivate(): void { activePanel?.dispose(); }
