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
  onData: (data: Uint8Array) => void;
  onControl: (control: KimiControl) => void;
  onStatus: (status: KimiStatus) => void;
}

export class KimiClient {
  private socket: WebSocket | null = null;
  private generation = 0;
  private readonly encoder = new TextEncoder();

  constructor(private readonly options: KimiClientOptions) {}

  connect(): void {
    this.closeSocket();
    const generation = ++this.generation;
    this.options.onStatus('connecting');
    const socket = new WebSocket(this.options.url);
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
      this.socket = null;
      this.options.onStatus('disconnected');
    };
    socket.onerror = () => {
      if (this.isCurrent(socket, generation)) this.options.onStatus('error');
    };
  }

  send(data: string | Uint8Array): boolean {
    if (this.socket?.readyState !== WebSocket.OPEN) return false;
    this.socket.send(typeof data === 'string' ? this.encoder.encode(data) : data);
    return true;
  }

  resize(cols: number, rows: number): boolean {
    if (this.socket?.readyState !== WebSocket.OPEN || cols < 1 || rows < 1) return false;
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
    const socket = this.socket;
    this.socket = null;
    if (socket) {
      socket.onclose = null;
      socket.onerror = null;
      socket.close();
    }
  }

  private isCurrent(socket: WebSocket, generation: number): boolean {
    return this.socket === socket && this.generation === generation;
  }
}
