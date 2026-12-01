import { KimiClient } from './kimi';
import type { KimiControl, KimiStatus } from './kimi';

class MockSocket {
  static readonly OPEN = 1;
  static instances: MockSocket[] = [];
  readonly sent: unknown[] = [];
  readonly url: string;
  binaryType = 'blob';
  readyState = 0;
  onopen: ((event: Event) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;

  constructor(url: string) {
    this.url = url;
    MockSocket.instances.push(this);
  }

  send(data: unknown) {
    this.sent.push(data);
  }

  close() {
    this.readyState = 3;
    this.onclose?.(new CloseEvent('close'));
  }

  open() {
    this.readyState = 1;
    this.onopen?.(new Event('open'));
  }

  message(data: unknown) {
    this.onmessage?.({ data } as MessageEvent);
  }
}

function setup(connectionTimeoutMs?: number, prepare?: { url: string; fresh: boolean }) {
  MockSocket.instances = [];
  vi.stubGlobal('WebSocket', MockSocket);
  const onData = vi.fn<(data: Uint8Array) => void>();
  const onControl = vi.fn<(control: KimiControl) => void>();
  const onStatus = vi.fn<(status: KimiStatus) => void>();
  const client = new KimiClient({ url: 'ws://localhost/kimi?fresh=0', prepare, onData, onControl, onStatus, connectionTimeoutMs });
  return { client, onData, onControl, onStatus };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((promiseResolve) => {
    resolve = promiseResolve;
  });
  return { promise, resolve };
}

describe('KimiClient', () => {
  it('routes raw binary VT data to xterm and JSON controls to the controller', () => {
    const { client, onData, onControl, onStatus } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();
    const bytes = Uint8Array.from([27, 91, 51, 49, 109]);

    socket.message(bytes.buffer);
    socket.message(JSON.stringify({ type: 'ready', cols: 80 }));

    expect(socket.binaryType).toBe('arraybuffer');
    expect(onData).toHaveBeenCalledWith(bytes);
    expect(onControl).toHaveBeenCalledWith({ type: 'ready', cols: 80 });
    expect(onStatus).toHaveBeenLastCalledWith('ready');
  });

  it('encodes xterm input as binary and sends resize as JSON text', () => {
    const { client } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();

    expect(client.send('ls\r')).toBe(true);
    expect(client.resize(120, 40)).toBe(true);

    expect(ArrayBuffer.isView(socket.sent[0])).toBe(true);
    expect(new TextDecoder().decode(socket.sent[0] as Uint8Array)).toBe('ls\r');
    expect(JSON.parse(socket.sent[1] as string)).toEqual({ type: 'resize', cols: 120, rows: 40 });
  });

  it.each([
    [19, 40],
    [120, 1],
    [Number.NaN, 40],
    [120, Number.NaN],
    [Number.POSITIVE_INFINITY, 40],
    [120, Number.NEGATIVE_INFINITY],
    [20.5, 40],
    [120, 40.5],
    [501, 40],
    [120, 201],
  ])('rejects invalid terminal dimensions %sx%s without sending', (cols, rows) => {
    const { client } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();

    expect(client.resize(cols, rows)).toBe(false);
    expect(socket.sent).toEqual([]);
  });

  it.each([
    [20, 2],
    [500, 200],
    [20, 200],
    [500, 2],
  ])('accepts valid terminal dimension boundary %sx%s', (cols, rows) => {
    const { client } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();

    expect(client.resize(cols, rows)).toBe(true);
    expect(JSON.parse(socket.sent[0] as string)).toEqual({ type: 'resize', cols, rows });
  });

  it('handles exit/error controls and ignores output from a replaced connection', () => {
    const { client, onData, onControl, onStatus } = setup();
    client.connect();
    const first = MockSocket.instances[0]!;
    client.connect();
    const second = MockSocket.instances[1]!;

    first.message(Uint8Array.from([65]).buffer);
    second.message(JSON.stringify({ type: 'exit', code: 1 }));
    second.message(JSON.stringify({ type: 'error', message: 'Session failed' }));

    expect(onData).not.toHaveBeenCalled();
    expect(onControl).toHaveBeenNthCalledWith(1, { type: 'exit', code: 1 });
    expect(onControl).toHaveBeenNthCalledWith(2, { type: 'error', message: 'Session failed' });
    expect(onStatus).toHaveBeenLastCalledWith('error');
  });

  it('times out the current connection with a retryable visible error', () => {
    vi.useFakeTimers();
    const { client, onControl, onStatus } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;

    vi.advanceTimersByTime(29_999);
    expect(onControl).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);

    expect(socket.readyState).toBe(3);
    expect(client.send('x')).toBe(false);
    expect(onStatus).toHaveBeenLastCalledWith('error');
    expect(onControl).toHaveBeenCalledWith({
      type: 'error',
      message: 'Terminal connection timed out. Reconnect to try again.',
    });
  });

  it('does not let a replaced connection timeout affect the new connection', () => {
    vi.useFakeTimers();
    const { client, onControl, onStatus } = setup(1_000);
    client.connect();
    vi.advanceTimersByTime(400);
    client.connect();
    const second = MockSocket.instances[1]!;

    vi.advanceTimersByTime(600);
    expect(second.readyState).toBe(0);
    expect(onControl).not.toHaveBeenCalled();

    second.open();
    second.message(JSON.stringify({ type: 'ready' }));
    vi.advanceTimersByTime(10_000);
    expect(second.readyState).toBe(1);
    expect(onStatus).toHaveBeenLastCalledWith('ready');
    expect(onControl).toHaveBeenCalledTimes(1);
    expect(onControl).toHaveBeenCalledWith({ type: 'ready' });
  });

  it('clears the default connection timeout after a normal ready control', () => {
    vi.useFakeTimers();
    const { client, onControl, onStatus } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();
    socket.message(JSON.stringify({ type: 'ready' }));

    vi.advanceTimersByTime(60_000);

    expect(socket.readyState).toBe(1);
    expect(onStatus).toHaveBeenLastCalledWith('ready');
    expect(onControl).toHaveBeenCalledTimes(1);
  });

  it('reports WebSocket failures as visible connection errors', () => {
    vi.useFakeTimers();
    const { client, onControl, onStatus } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;

    socket.onerror?.(new Event('error'));
    vi.advanceTimersByTime(30_000);

    expect(socket.readyState).toBe(3);
    expect(onStatus).toHaveBeenLastCalledWith('error');
    expect(onControl).toHaveBeenCalledWith({
      type: 'error',
      message: 'Terminal connection failed. Check the server and reconnect.',
    });
    expect(onControl).toHaveBeenCalledTimes(1);
  });

  it('posts prepare with same-origin credentials before opening the WebSocket', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 204 }));
    vi.stubGlobal('fetch', fetchMock);
    const { client, onStatus } = setup(undefined, { url: '/api/v1/prs/acme/orbit/42/kimi/prepare', fresh: true });

    client.connect();

    expect(MockSocket.instances).toHaveLength(0);
    await vi.waitFor(() => expect(MockSocket.instances).toHaveLength(1));
    expect(fetchMock).toHaveBeenCalledWith('/api/v1/prs/acme/orbit/42/kimi/prepare', expect.objectContaining({
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ fresh: true }),
      signal: expect.any(AbortSignal),
    }));
    expect(MockSocket.instances[0]?.url).toBe('ws://localhost/kimi?fresh=0');
    expect(onStatus).toHaveBeenLastCalledWith('connecting');
  });

  it.each([true, false])('falls back to the legacy WebSocket protocol on 404 with fresh=%s', async (fresh) => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 404 }));
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl } = setup(undefined, { url: '/kimi/prepare', fresh });

    client.connect();

    await vi.waitFor(() => expect(MockSocket.instances).toHaveLength(1));
    expect(MockSocket.instances[0]?.url).toBe(`ws://localhost/kimi?fresh=${fresh ? '1' : '0'}`);
    expect(onControl).not.toHaveBeenCalled();
  });

  it('shows the server prepare error without opening a WebSocket', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify({
      error: 'fatal: shallow.lock exists',
      code: 'kimi_context_failed',
    }), { status: 502, headers: { 'Content-Type': 'application/json' } }));
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl, onStatus } = setup(undefined, { url: '/kimi/prepare', fresh: false });

    client.connect();

    await vi.waitFor(() => expect(onControl).toHaveBeenCalledWith({
      type: 'error',
      message: 'fatal: shallow.lock exists',
    }));
    expect(MockSocket.instances).toHaveLength(0);
    expect(onStatus).toHaveBeenLastCalledWith('error');
  });

  it('does not fall back to the legacy WebSocket protocol on 500', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify({
      error: 'prepare exploded',
    }), { status: 500, headers: { 'Content-Type': 'application/json' } }));
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl, onStatus } = setup(undefined, { url: '/kimi/prepare', fresh: true });

    client.connect();

    await vi.waitFor(() => expect(onControl).toHaveBeenCalledWith({
      type: 'error',
      message: 'prepare exploded',
    }));
    expect(MockSocket.instances).toHaveLength(0);
    expect(onStatus).toHaveBeenLastCalledWith('error');
  });

  it('aborts an in-flight prepare on close and ignores its late response', async () => {
    const pending = deferred<Response>();
    let signal: AbortSignal | null | undefined;
    const fetchMock = vi.fn<typeof fetch>().mockImplementation((_input, init) => {
      signal = init?.signal;
      return pending.promise;
    });
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl, onStatus } = setup(undefined, { url: '/kimi/prepare', fresh: false });

    client.connect();
    client.close();

    expect(signal?.aborted).toBe(true);
    expect(onStatus).toHaveBeenLastCalledWith('idle');
    pending.resolve(new Response(null, { status: 204 }));
    await pending.promise;
    expect(MockSocket.instances).toHaveLength(0);
    expect(onControl).not.toHaveBeenCalled();
    expect(onStatus).toHaveBeenLastCalledWith('idle');
  });

  it('does not open a legacy WebSocket when a 404 arrives after close', async () => {
    const pending = deferred<Response>();
    const fetchMock = vi.fn<typeof fetch>().mockImplementation(() => pending.promise);
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl, onStatus } = setup(undefined, { url: '/kimi/prepare', fresh: true });

    client.connect();
    client.close();
    pending.resolve(new Response(null, { status: 404 }));
    await pending.promise;

    expect(MockSocket.instances).toHaveLength(0);
    expect(onControl).not.toHaveBeenCalled();
    expect(onStatus).toHaveBeenLastCalledWith('idle');
  });

  it('does not let a stale prepare response open a socket or replace the new state', async () => {
    const first = deferred<Response>();
    const second = deferred<Response>();
    const fetchMock = vi.fn<typeof fetch>()
      .mockImplementationOnce(() => first.promise)
      .mockImplementationOnce(() => second.promise);
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl, onStatus } = setup(undefined, { url: '/kimi/prepare', fresh: false });

    client.connect();
    const firstSignal = fetchMock.mock.calls[0]![1]?.signal;
    client.connect();
    expect(firstSignal?.aborted).toBe(true);

    second.resolve(new Response(null, { status: 204 }));
    await vi.waitFor(() => expect(MockSocket.instances).toHaveLength(1));
    const socket = MockSocket.instances[0]!;
    socket.open();
    socket.message(JSON.stringify({ type: 'ready' }));

    first.resolve(new Response(JSON.stringify({ error: 'stale failure' }), { status: 502 }));
    await first.promise;

    expect(MockSocket.instances).toHaveLength(1);
    expect(onControl).toHaveBeenCalledTimes(1);
    expect(onControl).toHaveBeenCalledWith({ type: 'ready' });
    expect(onStatus).toHaveBeenLastCalledWith('ready');
  });

  it('does not send while disconnected and closes without destroying server state', () => {
    const { client, onStatus } = setup();
    expect(client.send('x')).toBe(false);
    client.connect();
    client.close();

    expect(onStatus).toHaveBeenLastCalledWith('idle');
    expect(client.send('x')).toBe(false);
  });

  it('sends an explicit close control only for a connected session', () => {
    const { client } = setup();
    expect(client.closeSession()).toBe(false);
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();

    expect(client.closeSession()).toBe(true);
    expect(JSON.parse(socket.sent[0] as string)).toEqual({ type: 'close' });
    expect(client.send('x')).toBe(false);
  });
});
