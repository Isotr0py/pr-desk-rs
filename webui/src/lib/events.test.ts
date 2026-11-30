import { EventsClient } from './events';

class MockSocket {
  static instances: MockSocket[] = [];
  readonly url: string;
  onopen: ((event: Event) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;

  constructor(url: string) {
    this.url = url;
    MockSocket.instances.push(this);
  }

  send() {}
  close() {
    this.onclose?.(new CloseEvent('close'));
  }
  open() {
    this.onopen?.(new Event('open'));
  }
  message(data: unknown) {
    this.onmessage?.({ data: JSON.stringify(data) } as MessageEvent);
  }
}

describe('EventsClient', () => {
  it('resyncs on connect and when sequence numbers reveal a gap', () => {
    MockSocket.instances = [];
    vi.stubGlobal('WebSocket', MockSocket);
    const onEvent = vi.fn();
    const client = new EventsClient({ url: 'ws://localhost/events', onEvent, onStatus: vi.fn() });
    client.connect();
    const socket = MockSocket.instances[0]!;

    socket.open();
    socket.message({ seq: 4, type: 'rows_changed' });
    socket.message({ seq: 4, type: 'rows_changed' });
    socket.message({ seq: 6, type: 'inbox_changed' });

    expect(onEvent.mock.calls.map(([event]) => event)).toEqual([
      { type: 'resync' },
      { seq: 4, type: 'rows_changed' },
      { type: 'resync' },
      { seq: 6, type: 'inbox_changed' },
    ]);
    client.close();
  });

  it('accepts sequence 1 and resyncs after a server restart resets the stream', () => {
    vi.useFakeTimers();
    MockSocket.instances = [];
    vi.stubGlobal('WebSocket', MockSocket);
    const onEvent = vi.fn();
    const client = new EventsClient({ url: 'ws://localhost/events', onEvent, onStatus: vi.fn() });
    client.connect();
    const first = MockSocket.instances[0]!;
    first.open();
    first.message({ seq: 50, type: 'rows_changed' });

    first.onclose?.(new CloseEvent('close'));
    vi.advanceTimersByTime(750);
    const replacement = MockSocket.instances[1]!;
    replacement.open();
    replacement.message({ seq: 1, type: 'inbox_changed' });

    expect(onEvent.mock.calls.map(([event]) => event)).toEqual([
      { type: 'resync' },
      { seq: 50, type: 'rows_changed' },
      { type: 'resync' },
      { seq: 1, type: 'inbox_changed' },
    ]);
    client.close();
  });

  it('reconnects with backoff and resynchronizes the replacement stream', () => {
    vi.useFakeTimers();
    MockSocket.instances = [];
    vi.stubGlobal('WebSocket', MockSocket);
    const onEvent = vi.fn();
    const onStatus = vi.fn();
    const client = new EventsClient({ url: 'ws://localhost/events', onEvent, onStatus });
    client.connect();
    const first = MockSocket.instances[0]!;

    first.onclose?.(new CloseEvent('close'));
    vi.advanceTimersByTime(750);
    const second = MockSocket.instances[1]!;
    second.open();

    expect(MockSocket.instances).toHaveLength(2);
    expect(onStatus).toHaveBeenCalledWith('reconnecting');
    expect(onStatus).toHaveBeenLastCalledWith('connected');
    expect(onEvent).toHaveBeenCalledWith({ type: 'resync' });
    client.close();
  });
});
