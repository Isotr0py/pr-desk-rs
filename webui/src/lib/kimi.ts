export type KimiStatus = 'idle' | 'connecting' | 'ready' | 'disconnected' | 'error' | 'exited';
export type KimiSessionStatus = 'preparing' | 'ready' | 'running' | 'recovering' | 'closed' | 'error';
export type KimiEntryKind = 'user' | 'assistant' | 'thought' | 'tool' | 'plan' | 'status';

export interface KimiEntry {
  id: number | string;
  kind: KimiEntryKind;
  text: string;
  status?: string;
  toolCallId?: string;
  detail?: unknown;
}

export interface KimiPermissionOption {
  id: string;
  label: string;
  kind?: string;
}

export interface KimiPermission {
  id: string;
  toolCall: unknown;
  options: KimiPermissionOption[];
}

export interface KimiSnapshot {
  sessionId?: string;
  status: KimiSessionStatus;
  turnActive: boolean;
  stopReason?: string;
  entries: KimiEntry[];
  permissions: KimiPermission[];
  error?: string;
}

export type KimiControl =
  | { type: 'snapshot'; snapshot: KimiSnapshot }
  | { type: 'entry'; entry: KimiEntry }
  | { type: 'status'; status: KimiSessionStatus; error?: string }
  | { type: 'turn'; active: boolean; stopReason?: string }
  | { type: 'permission'; permission: KimiPermission }
  | { type: 'permission_resolved'; id: string }
  | { type: 'ready' }
  | { type: 'error'; message: string };

interface KimiClientOptions {
  url: string;
  prepare?: { url: string; fresh: boolean };
  onControl: (control: KimiControl) => void;
  onStatus: (status: KimiStatus) => void;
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
  return `Session preparation failed with status ${response.status}.`;
}

export class KimiClient {
  private socket: WebSocket | null = null;
  private generation = 0;
  private connectionTimeout: ReturnType<typeof setTimeout> | null = null;
  private prepareController: AbortController | null = null;

  constructor(private readonly options: KimiClientOptions) {}

  connect(): void {
    this.closeSocket();
    const generation = ++this.generation;
    this.options.onStatus('connecting');
    this.connectionTimeout = setTimeout(() => {
      if (this.generation !== generation) return;
      this.closeSocket();
      this.options.onStatus('error');
      this.options.onControl({ type: 'error', message: 'Session connection timed out. Reconnect to try again.' });
    }, 30_000);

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
      if (!response.ok) {
        const message = await prepareErrorMessage(response);
        if (!this.isCurrentPreflight(controller, generation)) return;
        this.failPreflight(message);
        return;
      }
      this.prepareController = null;
      this.openSocket(generation);
    } catch (error) {
      if (!this.isCurrentPreflight(controller, generation)) return;
      const detail = error instanceof Error ? error.message.trim() : '';
      this.failPreflight(detail
        ? `Session preparation failed: ${detail}`
        : 'Session preparation failed. Check the server and reconnect.');
    }
  }

  private failPreflight(message: string): void {
    this.closeSocket();
    this.options.onStatus('error');
    this.options.onControl({ type: 'error', message });
  }

  private openSocket(generation: number): void {
    if (this.generation !== generation) return;
    const socket = new WebSocket(this.options.url);
    this.socket = socket;

    socket.onopen = () => {
      if (this.isCurrent(socket, generation)) this.options.onStatus('connecting');
    };
    socket.onmessage = (event) => {
      if (!this.isCurrent(socket, generation) || typeof event.data !== 'string') return;
      try {
        const control = JSON.parse(event.data) as KimiControl;
        if (!control || typeof control.type !== 'string') return;
        if (control.type === 'ready' || control.type === 'snapshot') {
          this.clearConnectionTimeout();
          this.options.onStatus('ready');
        }
        if (control.type === 'error') {
          this.clearConnectionTimeout();
          this.options.onStatus('error');
        }
        this.options.onControl(control);
      } catch {
        this.options.onControl({ type: 'error', message: 'Invalid session event' });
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
      this.options.onControl({ type: 'error', message: 'Session connection failed. Check the server and reconnect.' });
    };
  }

  sendPrompt(text: string): boolean {
    const prompt = text.trim();
    if (!prompt) return false;
    return this.sendJson({ type: 'prompt', text: prompt });
  }

  cancel(): boolean {
    return this.sendJson({ type: 'cancel' });
  }

  respondPermission(requestId: string, optionId: string): boolean {
    return this.sendJson({ type: 'permission', requestId, optionId });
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

  private sendJson(payload: unknown): boolean {
    if (this.socket?.readyState !== WebSocket.OPEN) return false;
    this.socket.send(JSON.stringify(payload));
    return true;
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
