import { deferred } from '../test/deferred';
import { KimiClient } from './kimi';
import type { KimiControl, KimiSnapshot, KimiStatus } from './kimi';

class MockSocket {
  static readonly OPEN = 1;
  static instances: MockSocket[] = [];
  readonly sent: unknown[] = [];
  readonly url: string;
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

  message(control: unknown) {
    this.onmessage?.({ data: JSON.stringify(control) } as MessageEvent);
  }
}

function snapshot(overrides: Partial<KimiSnapshot> = {}): KimiSnapshot {
  return {
    sessionId: 'session-1',
    status: 'ready',
    turnActive: false,
    entries: [],
    permissions: [],
    ...overrides,
  };
}

function setup(prepare?: { url: string; fresh: boolean }) {
  MockSocket.instances = [];
  vi.stubGlobal('WebSocket', MockSocket);
  const onControl = vi.fn<(control: KimiControl) => void>();
  const onStatus = vi.fn<(status: KimiStatus) => void>();
  const client = new KimiClient({ url: 'ws://localhost/kimi', prepare, onControl, onStatus });
  return { client, onControl, onStatus };
}

describe('KimiClient ACP protocol', () => {
  it('accepts a snapshot as the initial handshake and forwards structured controls', () => {
    vi.useFakeTimers();
    const { client, onControl, onStatus } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();
    const initial = snapshot({ entries: [{ id: 1, kind: 'assistant', text: 'Hello' }] });

    socket.message({ type: 'snapshot', snapshot: initial });
    socket.message({ type: 'entry', entry: { id: 2, kind: 'thought', text: 'Checking' } });
    vi.advanceTimersByTime(30_000);

    expect(onStatus).toHaveBeenLastCalledWith('ready');
    expect(onControl).toHaveBeenNthCalledWith(1, { type: 'snapshot', snapshot: initial });
    expect(onControl).toHaveBeenNthCalledWith(2, { type: 'entry', entry: { id: 2, kind: 'thought', text: 'Checking' } });
    expect(socket.readyState).toBe(MockSocket.OPEN);
  });

  it('keeps support for an explicit ready control', () => {
    const { client, onControl, onStatus } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();

    socket.message({ type: 'ready' });

    expect(onStatus).toHaveBeenLastCalledWith('ready');
    expect(onControl).toHaveBeenCalledWith({ type: 'ready' });
  });

  it('sends prompt, cancel, and permission responses as exact JSON text frames', () => {
    const { client } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();

    expect(client.sendPrompt('  Review this PR  ')).toBe(true);
    expect(client.cancel()).toBe(true);
    expect(client.respondPermission('request-1', 'allow-once')).toBe(true);

    expect(socket.sent).toEqual([
      JSON.stringify({ type: 'prompt', text: 'Review this PR' }),
      JSON.stringify({ type: 'cancel' }),
      JSON.stringify({ type: 'permission', requestId: 'request-1', optionId: 'allow-once' }),
    ]);
    expect(socket.sent.every((frame) => typeof frame === 'string')).toBe(true);
  });

  it.each(['', ' ', '\n\t'])('rejects an empty prompt %j without sending', (prompt) => {
    const { client } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();

    expect(client.sendPrompt(prompt)).toBe(false);
    expect(socket.sent).toEqual([]);
  });

  it('does not send while disconnected', () => {
    const { client } = setup();

    expect(client.sendPrompt('hello')).toBe(false);
    expect(client.cancel()).toBe(false);
    expect(client.respondPermission('request-1', 'allow')).toBe(false);
    expect(client.closeSession()).toBe(false);
  });

  it('closes only the socket on disconnect without sending a close control', () => {
    const { client, onStatus } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();

    client.close();

    expect(socket.sent).toEqual([]);
    expect(socket.readyState).toBe(3);
    expect(client.sendPrompt('hello')).toBe(false);
    expect(onStatus).toHaveBeenLastCalledWith('idle');
  });

  it('sends close only for Stop session and then disconnects locally', () => {
    const { client } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;
    socket.open();

    expect(client.closeSession()).toBe(true);

    expect(socket.sent).toEqual([JSON.stringify({ type: 'close' })]);
    expect(socket.readyState).toBe(3);
    expect(client.cancel()).toBe(false);
  });

  it('ignores events and errors from a stale socket', () => {
    const { client, onControl, onStatus } = setup();
    client.connect();
    const first = MockSocket.instances[0]!;
    client.connect();
    const second = MockSocket.instances[1]!;
    second.open();

    first.message({ type: 'entry', entry: { id: 1, kind: 'assistant', text: 'stale' } });
    first.onerror?.(new Event('error'));
    second.message({ type: 'snapshot', snapshot: snapshot() });

    expect(onControl).toHaveBeenCalledTimes(1);
    expect(onControl).toHaveBeenCalledWith({ type: 'snapshot', snapshot: snapshot() });
    expect(onStatus).toHaveBeenLastCalledWith('ready');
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
    expect(client.cancel()).toBe(false);
    expect(onStatus).toHaveBeenLastCalledWith('error');
    expect(onControl).toHaveBeenCalledWith({
      type: 'error',
      message: 'Session connection timed out. Reconnect to try again.',
    });
  });

  it('isolates replacement connection timeouts', () => {
    vi.useFakeTimers();
    const { client, onControl } = setup();
    client.connect();
    vi.advanceTimersByTime(15_000);
    client.connect();
    const second = MockSocket.instances[1]!;

    vi.advanceTimersByTime(15_000);
    expect(second.readyState).toBe(0);
    expect(onControl).not.toHaveBeenCalled();

    second.open();
    second.message({ type: 'ready' });
    vi.advanceTimersByTime(30_000);
    expect(second.readyState).toBe(MockSocket.OPEN);
    expect(onControl).toHaveBeenCalledTimes(1);
  });

  it('reports WebSocket and malformed JSON failures as visible errors', () => {
    vi.useFakeTimers();
    const { client, onControl, onStatus } = setup();
    client.connect();
    const socket = MockSocket.instances[0]!;

    socket.onmessage?.({ data: '{bad json' } as MessageEvent);
    socket.onerror?.(new Event('error'));
    vi.advanceTimersByTime(30_000);

    expect(socket.readyState).toBe(3);
    expect(onStatus).toHaveBeenLastCalledWith('error');
    expect(onControl).toHaveBeenNthCalledWith(1, { type: 'error', message: 'Invalid session event' });
    expect(onControl).toHaveBeenNthCalledWith(2, {
      type: 'error',
      message: 'Session connection failed. Check the server and reconnect.',
    });
  });

  it.each([true, false])('posts fresh=%s with credentials before opening a query-free WebSocket', async (fresh) => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 204 }));
    vi.stubGlobal('fetch', fetchMock);
    const { client, onStatus } = setup({ url: '/api/v1/prs/acme/orbit/42/kimi/prepare', fresh });

    client.connect();

    expect(MockSocket.instances).toHaveLength(0);
    await vi.waitFor(() => expect(MockSocket.instances).toHaveLength(1), { interval: 1 });
    expect(fetchMock).toHaveBeenCalledWith('/api/v1/prs/acme/orbit/42/kimi/prepare', expect.objectContaining({
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ fresh }),
      signal: expect.any(AbortSignal),
    }));
    expect(MockSocket.instances[0]?.url).toBe('ws://localhost/kimi');
    expect(onStatus).toHaveBeenLastCalledWith('connecting');
  });

  it('treats a prepare 404 as an error instead of using the legacy protocol', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response('not found', { status: 404 }));
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl } = setup({ url: '/kimi/prepare', fresh: false });

    client.connect();

    await vi.waitFor(() => expect(onControl).toHaveBeenCalledWith({ type: 'error', message: 'not found' }), { interval: 1 });
    expect(MockSocket.instances).toHaveLength(0);
  });

  it('extracts nested server prepare errors without opening a WebSocket', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify({
      detail: { message: 'fatal: shallow.lock exists' },
    }), { status: 502, headers: { 'Content-Type': 'application/json' } }));
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl, onStatus } = setup({ url: '/kimi/prepare', fresh: false });

    client.connect();

    await vi.waitFor(() => expect(onControl).toHaveBeenCalledWith({
      type: 'error',
      message: 'fatal: shallow.lock exists',
    }), { interval: 1 });
    expect(MockSocket.instances).toHaveLength(0);
    expect(onStatus).toHaveBeenLastCalledWith('error');
  });

  it('aborts an in-flight prepare on disconnect and ignores its late response', async () => {
    const pending = deferred<Response>();
    let signal: AbortSignal | null | undefined;
    const fetchMock = vi.fn<typeof fetch>().mockImplementation((_input, init) => {
      signal = init?.signal;
      return pending.promise;
    });
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl, onStatus } = setup({ url: '/kimi/prepare', fresh: false });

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

  it('does not let a stale prepare response open a socket or replace the new state', async () => {
    const first = deferred<Response>();
    const second = deferred<Response>();
    const fetchMock = vi.fn<typeof fetch>()
      .mockImplementationOnce(() => first.promise)
      .mockImplementationOnce(() => second.promise);
    vi.stubGlobal('fetch', fetchMock);
    const { client, onControl, onStatus } = setup({ url: '/kimi/prepare', fresh: false });

    client.connect();
    const firstSignal = fetchMock.mock.calls[0]![1]?.signal;
    client.connect();
    expect(firstSignal?.aborted).toBe(true);

    second.resolve(new Response(null, { status: 204 }));
    await vi.waitFor(() => expect(MockSocket.instances).toHaveLength(1), { interval: 1 });
    const socket = MockSocket.instances[0]!;
    socket.open();
    socket.message({ type: 'ready' });

    first.resolve(new Response(JSON.stringify({ error: 'stale failure' }), { status: 502 }));
    await first.promise;

    expect(MockSocket.instances).toHaveLength(1);
    expect(onControl).toHaveBeenCalledTimes(1);
    expect(onControl).toHaveBeenCalledWith({ type: 'ready' });
    expect(onStatus).toHaveBeenLastCalledWith('ready');
  });
});
