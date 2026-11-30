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

function setup() {
  MockSocket.instances = [];
  vi.stubGlobal('WebSocket', MockSocket);
  const onData = vi.fn<(data: Uint8Array) => void>();
  const onControl = vi.fn<(control: KimiControl) => void>();
  const onStatus = vi.fn<(status: KimiStatus) => void>();
  const client = new KimiClient({ url: 'ws://localhost/kimi?fresh=0', onData, onControl, onStatus });
  return { client, onData, onControl, onStatus };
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
