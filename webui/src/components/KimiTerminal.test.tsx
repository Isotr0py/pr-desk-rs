import { act, fireEvent, render } from '@testing-library/react';
import { KimiTerminal } from './KimiTerminal';

const mocks = vi.hoisted(() => ({
  fit: vi.fn(),
  proposeDimensions: vi.fn(),
  resize: vi.fn(),
  connect: vi.fn(),
  close: vi.fn(),
  closeSession: vi.fn(),
  send: vi.fn(),
  reset: vi.fn(),
  writeln: vi.fn(),
  onControl: null as ((control: { type: string }) => void) | null,
  options: null as {
    url: string;
    prepare?: { url: string; fresh: boolean };
    onControl: (control: { type: string }) => void;
  } | null,
}));

vi.mock('@xterm/addon-fit', () => ({
  FitAddon: class {
    fit = mocks.fit;
    proposeDimensions = mocks.proposeDimensions;
  },
}));

vi.mock('@xterm/xterm', () => ({
  Terminal: class {
    cols = 120;
    rows = 40;
    options = {};
    loadAddon = vi.fn();
    open = vi.fn();
    reset = mocks.reset;
    writeln = mocks.writeln;
    write = vi.fn();
    focus = vi.fn();
    onData = vi.fn(() => ({ dispose: vi.fn() }));
    dispose = vi.fn();
  },
}));

vi.mock('../lib/kimi', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/kimi')>();
  return {
    ...actual,
    KimiClient: class {
      constructor(options: {
        url: string;
        prepare?: { url: string; fresh: boolean };
        onControl: (control: { type: string }) => void;
      }) {
        mocks.options = options;
        mocks.onControl = options.onControl;
      }
      connect = mocks.connect;
      close = mocks.close;
      closeSession = mocks.closeSession;
      resize = mocks.resize;
      send = mocks.send;
    },
  };
});

let containerWidth = 800;
let containerHeight = 600;

vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
  callback(0);
  return 1;
});
vi.stubGlobal('cancelAnimationFrame', vi.fn());

beforeEach(() => {
  vi.clearAllMocks();
  mocks.onControl = null;
  mocks.options = null;
  containerWidth = 800;
  containerHeight = 600;
  mocks.proposeDimensions.mockReturnValue({ cols: 120, rows: 40 });
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(() => containerWidth);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(() => containerHeight);
});

function renderTerminal() {
  return render(<KimiTerminal pr={{ repo: 'acme/orbit', number: 42 }} enabled theme="dark" />);
}

describe('KimiTerminal sizing', () => {
  it('prepares the requested session and always opens the WebSocket with fresh=0', () => {
    const view = renderTerminal();
    const path = '/api/v1/prs/acme/orbit/42/kimi';
    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = `${protocol}//${window.location.host}${path}?fresh=0`;

    expect(mocks.options).toMatchObject({ url, prepare: { url: `${path}/prepare`, fresh: false } });

    fireEvent.click(view.getByRole('button', { name: 'New session' }));
    fireEvent.click(view.getByRole('button', { name: 'Start fresh' }));

    expect(mocks.options).toMatchObject({ url, prepare: { url: `${path}/prepare`, fresh: true } });
  });

  it('fits after ready and sends the terminal actual dimensions', () => {
    renderTerminal();
    mocks.fit.mockClear();

    act(() => mocks.onControl?.({ type: 'ready' }));

    expect(mocks.fit).toHaveBeenCalledTimes(1);
    expect(mocks.resize).toHaveBeenCalledWith(120, 40);
  });

  it('does not fit or resize when the container has zero size', () => {
    containerWidth = 0;
    renderTerminal();

    act(() => mocks.onControl?.({ type: 'ready' }));

    expect(mocks.proposeDimensions).not.toHaveBeenCalled();
    expect(mocks.fit).not.toHaveBeenCalled();
    expect(mocks.resize).not.toHaveBeenCalled();
  });

  it('does not fit or resize when proposed dimensions are too narrow', () => {
    mocks.proposeDimensions.mockReturnValue({ cols: 19, rows: 40 });
    renderTerminal();

    act(() => mocks.onControl?.({ type: 'ready' }));

    expect(mocks.fit).not.toHaveBeenCalled();
    expect(mocks.resize).not.toHaveBeenCalled();
  });

  it('does not reset replay output or write a static connecting message', () => {
    renderTerminal();

    expect(mocks.reset).not.toHaveBeenCalled();
    expect(mocks.writeln).not.toHaveBeenCalledWith(expect.stringMatching(/Connecting to the existing session/i));
  });
});
