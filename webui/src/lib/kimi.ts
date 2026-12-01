export type KimiStatus = 'idle' | 'connecting' | 'ready' | 'disconnected' | 'error' | 'exited';

export interface KimiControl {
  type: string;
  text?: string;
  message?: string;
  status?: string;
  code?: number;
  [key: string]: unknown;
}

interface KimiClientOptions {
  url: string;
  prepare?: { url: string; fresh: boolean };
  onData: (data: Uint8Array) => void;
  onControl: (control: KimiControl) => void;
  onStatus: (status: KimiStatus) => void;
  connectionTimeoutMs?: number;
}

function errorMessage(payload: unknown): string | null {
  if (typeof payload === 'string') return payload.trim() || null;
  if (!payload || typeof payload !== 'object') return null;
  const body = payload as Record<string, unknown>;
  for (const key of ['error', 'message', 'detail']) {
    const value = body[key];
    if (typeof value === 'string' && value.trim()) return value;
    if (value && typeof value === 'object') {
      const nested = errorMessage(value);
      if (nested) return nested;
    }
  }
  return null;
}

async function prepareErrorMessage(response: Response): Promise<string> {
  const text = await response.text();
  if (text.trim()) {
    try {
      const message = errorMessage(JSON.parse(text) as unknown);
      if (message) return message;
    } catch {
      return text.trim();
    }
  }
  return `Terminal preparation failed with status ${response.status}.`;
}

function legacySocketUrl(url: string, fresh: boolean): string {
  const legacyUrl = new URL(url);
  legacyUrl.searchParams.set('fresh', fresh ? '1' : '0');
  return legacyUrl.toString();
}

export function isValidTerminalSize(cols: number, rows: number): boolean {
  return Number.isFinite(cols) && Number.isFinite(rows)
    && Number.isInteger(cols) && Number.isInteger(rows)
    && cols >= 20 && cols <= 500 && rows >= 2 && rows <= 200;
}

export class KimiClient {
  private socket: WebSocket | null = null;
  private generation = 0;
  private connectionTimeout: ReturnType<typeof setTimeout> | null = null;
  private prepareController: AbortController | null = null;
  private readonly encoder = new TextEncoder();

  constructor(private readonly options: KimiClientOptions) {}

  connect(): void {
    this.closeSocket();
    const generation = ++this.generation;
    this.options.onStatus('connecting');
    this.connectionTimeout = setTimeout(() => {
      if (this.generation !== generation) return;
      this.closeSocket();
      this.options.onStatus('error');
      this.options.onControl({ type: 'error', message: 'Terminal connection timed out. Reconnect to try again.' });
    }, this.options.connectionTimeoutMs ?? 30_000);

    if (this.options.prepare) {
      void this.prepareAndConnect(generation);
    } else {
      this.openSocket(generation);
    }
  }

  private async prepareAndConnect(generation: number): Promise<void> {
    const prepare = this.options.prepare;
    if (!prepare) return;
    const controller = new AbortController();
    this.prepareController = controller;
    try {
      const response = await fetch(prepare.url, {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ fresh: prepare.fresh }),
        signal: controller.signal,
      });
      if (!this.isCurrentPreflight(controller, generation)) return;
      if (response.status !== 404 && !response.ok) {
        const message = await prepareErrorMessage(response);
        if (!this.isCurrentPreflight(controller, generation)) return;
        this.failPreflight(message);
        return;
      }
      this.prepareController = null;
      this.openSocket(
        generation,
        response.status === 404 ? legacySocketUrl(this.options.url, prepare.fresh) : this.options.url,
      );
    } catch (error) {
      if (!this.isCurrentPreflight(controller, generation)) return;
      const detail = error instanceof Error ? error.message.trim() : '';
      this.failPreflight(detail
        ? `Terminal preparation failed: ${detail}`
        : 'Terminal preparation failed. Check the server and reconnect.');
    }
  }

  private failPreflight(message: string): void {
    this.closeSocket();
    this.options.onStatus('error');
    this.options.onControl({ type: 'error', message });
  }

  private openSocket(generation: number, url = this.options.url): void {
    if (this.generation !== generation) return;
    const socket = new WebSocket(url);
    socket.binaryType = 'arraybuffer';
    this.socket = socket;

    socket.onopen = () => {
      if (this.isCurrent(socket, generation)) this.options.onStatus('connecting');
    };
    socket.onmessage = (event) => {
      if (!this.isCurrent(socket, generation)) return;
      if (typeof event.data === 'string') {
        try {
          const control = JSON.parse(event.data) as KimiControl;
          if (control && typeof control.type === 'string') {
            if (control.type === 'ready' || control.type === 'exit' || control.type === 'error') {
              this.clearConnectionTimeout();
            }
            if (control.type === 'ready') this.options.onStatus('ready');
            if (control.type === 'exit') this.options.onStatus('exited');
            if (control.type === 'error') this.options.onStatus('error');
            this.options.onControl(control);
          }
        } catch {
          this.options.onControl({ type: 'error', message: 'Invalid terminal control message' });
        }
        return;
      }
      if (event.data instanceof ArrayBuffer) {
        this.options.onData(new Uint8Array(event.data));
      } else if (event.data instanceof Blob) {
        void event.data.arrayBuffer().then((buffer) => {
          if (this.isCurrent(socket, generation)) this.options.onData(new Uint8Array(buffer));
        });
      }
    };
    socket.onclose = () => {
      if (!this.isCurrent(socket, generation)) return;
      this.clearConnectionTimeout();
      this.socket = null;
      this.options.onStatus('disconnected');
    };
    socket.onerror = () => {
      if (!this.isCurrent(socket, generation)) return;
      this.closeSocket();
      this.options.onStatus('error');
      this.options.onControl({ type: 'error', message: 'Terminal connection failed. Check the server and reconnect.' });
    };
  }

  send(data: string | Uint8Array): boolean {
    if (this.socket?.readyState !== WebSocket.OPEN) return false;
    this.socket.send(typeof data === 'string' ? this.encoder.encode(data) : data);
    return true;
  }

  resize(cols: number, rows: number): boolean {
    if (this.socket?.readyState !== WebSocket.OPEN || !isValidTerminalSize(cols, rows)) return false;
    this.socket.send(JSON.stringify({ type: 'resize', cols, rows }));
    return true;
  }

  closeSession(): boolean {
    if (this.socket?.readyState !== WebSocket.OPEN) return false;
    this.socket.send(JSON.stringify({ type: 'close' }));
    this.close();
    return true;
  }

  close(): void {
    this.generation += 1;
    this.closeSocket();
    this.options.onStatus('idle');
  }

  private closeSocket(): void {
    this.clearConnectionTimeout();
    const controller = this.prepareController;
    this.prepareController = null;
    controller?.abort();
    const socket = this.socket;
    this.socket = null;
    if (socket) {
      socket.onclose = null;
      socket.onerror = null;
      socket.close();
    }
  }

  private clearConnectionTimeout(): void {
    if (this.connectionTimeout !== null) clearTimeout(this.connectionTimeout);
    this.connectionTimeout = null;
  }

  private isCurrentPreflight(controller: AbortController, generation: number): boolean {
    return this.prepareController === controller && this.generation === generation;
  }

  private isCurrent(socket: WebSocket, generation: number): boolean {
    return this.socket === socket && this.generation === generation;
  }
}
