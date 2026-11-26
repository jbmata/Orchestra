import * as vscode from 'vscode';
import { randomBytes } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import * as path from 'node:path';
import { OrchestraClient } from './client';

let activePanel: vscode.WebviewPanel | undefined;

export function activate(context: vscode.ExtensionContext): void {
  const log = vscode.window.createOutputChannel('Orchestra');
  context.subscriptions.push(log, vscode.commands.registerCommand('orchestra.open', async () => {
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
    const configured = vscode.workspace.getConfiguration('orchestra').get<string>('serverPath', '');
    const executable = configured || context.asAbsolutePath(path.join('bin', process.platform === 'win32' ? 'orchestra-server.exe' : 'orchestra-server'));
    if (!path.isAbsolute(executable) || !existsSync(executable)) {
      await vscode.window.showErrorMessage('No se encuentra orchestra-server. Configura Orchestra: Server Path o compila el paquete con npm run package.');
      return;
    }

    const panel = vscode.window.createWebviewPanel('orchestra', 'Orchestra', vscode.ViewColumn.Beside, {
      enableScripts: true,
      retainContextWhenHidden: true,
      localResourceRoots: [vscode.Uri.joinPath(context.extensionUri, 'out/ui'), vscode.Uri.joinPath(context.extensionUri, 'media')],
    });
    activePanel = panel;
    const client = new OrchestraClient(executable, folder.uri.fsPath, text => log.append(text));
    let initialized: Promise<unknown> | undefined;
    client.on('task', params => { void panel.webview.postMessage({ type: 'task', params }); });
    client.on('disconnected', message => { void panel.webview.postMessage({ type: 'disconnected', message }); });
    const messages = panel.webview.onDidReceiveMessage(async (message: unknown) => {
      if (!message || typeof message !== 'object') return;
      const incoming = message as Record<string, unknown>;
      if (incoming.type === 'ready') {
        try {
          initialized ??= client.initialize();
          await initialized;
          await panel.webview.postMessage({ type: 'ready', workspace: folder.uri.fsPath });
        } catch (error) {
          await panel.webview.postMessage({ type: 'disconnected', message: errorMessage(error) });
        }
        return;
      }
      if (!Number.isSafeInteger(incoming.id) || typeof incoming.method !== 'string') return;
      try {
        if (!vscode.workspace.isTrusted) throw new Error('El proyecto no es de confianza');
        if (!initialized) throw new Error('El motor no está inicializado');
        await initialized;
        if (!['agents/list', 'tasks/start', 'tasks/cancel'].includes(incoming.method)) throw new Error('Operación no permitida');
        const result = await client.request(incoming.method, incoming.params);
        await panel.webview.postMessage({ type: 'response', id: incoming.id, result });
      } catch (error) {
        await panel.webview.postMessage({ type: 'response', id: incoming.id, error: errorMessage(error) });
      }
    });
    panel.onDidDispose(() => { messages.dispose(); client.dispose(); activePanel = undefined; });
    context.subscriptions.push(panel);

    const nonce = randomBytes(24).toString('hex');
    const resource = (...parts: string[]) => panel.webview.asWebviewUri(vscode.Uri.joinPath(context.extensionUri, ...parts)).toString();
    let html = readFileSync(context.asAbsolutePath('out/ui/panel.html'), 'utf8');
    const replacements: Record<string, string> = {
      '{{cspSource}}': panel.webview.cspSource,
      '{{nonce}}': nonce,
      '{{styleUri}}': resource('out', 'ui', 'panel.css'),
      '{{bridgeUri}}': resource('media', 'vscode-bridge.js'),
      '{{panelUri}}': resource('out', 'ui', 'panel.js'),
    };
    for (const [key, value] of Object.entries(replacements)) html = html.replaceAll(key, value);
    panel.webview.html = html;
  }));
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function deactivate(): void { activePanel?.dispose(); }
