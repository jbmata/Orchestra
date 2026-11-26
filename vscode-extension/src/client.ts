import { spawn, ChildProcessWithoutNullStreams } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { MAX_FRAME_BYTES, PROTOCOL_VERSION, InitializeResult, TaskEvent } from '../../ui/src/protocol';

export class OrchestraClient extends EventEmitter {
  private readonly child: ChildProcessWithoutNullStreams;
  private readonly pending = new Map<number, { resolve(value: unknown): void; reject(error: Error): void; timer: NodeJS.Timeout }>();
  private nextId = 0;
  private buffer = '';
  private closed = false;

  constructor(executable: string, workspace: string, diagnostic: (text: string) => void) {
    super();
    this.child = spawn(executable, ['--workspace', workspace], { cwd: workspace, windowsHide: true, shell: false });
    this.child.stdout.setEncoding('utf8');
    this.child.stdout.on('data', (chunk: string) => {
      this.buffer += chunk;
      let newline: number;
      while ((newline = this.buffer.indexOf('\n')) >= 0) {
        const line = this.buffer.slice(0, newline);
        this.buffer = this.buffer.slice(newline + 1);
        if (Buffer.byteLength(line) > MAX_FRAME_BYTES) { this.fail(new Error('Respuesta demasiado grande')); return; }
        try { this.receive(JSON.parse(line)); }
        catch { this.fail(new Error('Respuesta inválida del motor de Orchestra')); return; }
      }
      if (Buffer.byteLength(this.buffer) > MAX_FRAME_BYTES) this.fail(new Error('Respuesta demasiado grande'));
    });
    this.child.stderr.setEncoding('utf8');
    this.child.stderr.on('data', diagnostic);
    this.child.stdin.on('error', (error) => this.fail(error));
    this.child.on('error', (error) => this.fail(error));
    this.child.on('close', (code) => this.fail(new Error(`El motor de Orchestra se cerró (${code ?? 'señal'})`)));
  }

  async initialize(): Promise<InitializeResult> {
    const result = await this.request<InitializeResult>('initialize', { protocol_version: PROTOCOL_VERSION });
    if (result.protocol_version !== PROTOCOL_VERSION) {
      this.dispose();
      throw new Error('Versión incompatible del motor de Orchestra');
    }
    return result;
  }

  request<T>(method: string, params: unknown = {}): Promise<T> {
    if (this.closed) return Promise.reject(new Error('Motor desconectado. Vuelve a abrir el panel.'));
    const id = ++this.nextId;
    const frame = JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n';
    if (Buffer.byteLength(frame) > MAX_FRAME_BYTES) return Promise.reject(new Error('Petición demasiado grande'));
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.fail(new Error(`El motor no respondió a ${method}`));
      }, 30_000);
      this.pending.set(id, { resolve: value => resolve(value as T), reject, timer });
      this.child.stdin.write(frame, error => { if (error) this.fail(error); });
    });
  }

  private receive(message: unknown): void {
    if (!message || typeof message !== 'object') throw new Error('invalid envelope');
    const wire = message as Record<string, unknown>;
    if (wire.jsonrpc !== '2.0') throw new Error('invalid version');
    if (wire.method === 'task/event') {
      this.emit('task', wire.params as TaskEvent);
      return;
    }
    if (typeof wire.id !== 'number') throw new Error('invalid response id');
    const pending = this.pending.get(wire.id);
    if (!pending) return;
    this.pending.delete(wire.id);
    clearTimeout(pending.timer);
    if (wire.error && typeof wire.error === 'object') {
      const error = wire.error as { message?: unknown };
      pending.reject(new Error(typeof error.message === 'string' ? error.message : 'Error del motor'));
    } else if ('result' in wire) pending.resolve(wire.result);
    else { pending.reject(new Error('Respuesta sin resultado')); throw new Error('invalid response'); }
  }

  private fail(error: Error): void {
    if (this.closed) return;
    this.emit('disconnected', error.message);
    this.dispose(error);
  }

  dispose(error = new Error('Conexión cerrada')): void {
    if (this.closed) return;
    this.closed = true;
    for (const pending of this.pending.values()) { clearTimeout(pending.timer); pending.reject(error); }
    this.pending.clear();
    this.child.stdin.end();
    const timeout = setTimeout(() => { this.child.kill(); }, 12_000);
    timeout.unref();
    this.child.once('exit', () => clearTimeout(timeout));
  }
}
