import type { ServerEvent } from '../types';

export type ConnectionStatus = 'connecting' | 'connected' | 'reconnecting' | 'closed';

interface EventsClientOptions {
  url: string;
  onEvent: (event: ServerEvent) => void;
  onStatus: (status: ConnectionStatus) => void;
  reconnect?: boolean;
}

export class EventsClient {
  private socket: WebSocket | null = null;
  private retry = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private stopped = false;
  private lastSeq: number | null = null;
  private readonly reconnect: boolean;

  constructor(private readonly options: EventsClientOptions) {
    this.reconnect = options.reconnect ?? true;
  }

  connect(): void {
    this.stopped = false;
    this.options.onStatus(this.retry ? 'reconnecting' : 'connecting');
    const socket = new WebSocket(this.options.url);
    this.socket = socket;

    socket.onopen = () => {
      if (socket !== this.socket) return;
      this.retry = 0;
      this.lastSeq = null;
      this.options.onStatus('connected');
      this.options.onEvent({ type: 'resync' });
    };
    socket.onmessage = (message) => {
      if (socket !== this.socket || typeof message.data !== 'string') return;
      try {
        const event = JSON.parse(message.data) as ServerEvent;
        if (!event || typeof event.type !== 'string') return;
        if (typeof event.seq === 'number') {
          if (this.lastSeq !== null && event.seq <= this.lastSeq) return;
          if (this.lastSeq !== null && event.seq > this.lastSeq + 1) {
            this.options.onEvent({ type: 'resync' });
          }
          this.lastSeq = event.seq;
        }
        this.options.onEvent(event);
      } catch {
        return;
      }
    };
    socket.onclose = () => {
      if (socket !== this.socket) return;
      this.socket = null;
      if (this.stopped || !this.reconnect) {
        this.options.onStatus('closed');
        return;
      }
      this.retry += 1;
      this.options.onStatus('reconnecting');
      const delay = Math.min(15_000, 750 * 2 ** Math.min(this.retry - 1, 5));
      this.timer = setTimeout(() => this.connect(), delay);
    };
    socket.onerror = () => socket.close();
  }

  close(): void {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    const socket = this.socket;
    this.socket = null;
    socket?.close();
    this.options.onStatus('closed');
  }
}
