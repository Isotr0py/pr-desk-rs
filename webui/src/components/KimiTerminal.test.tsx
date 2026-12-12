import { act, fireEvent, render, screen } from '@testing-library/react';
import { KimiTerminal } from './KimiTerminal';
import type { KimiControl, KimiSnapshot, KimiStatus } from '../lib/kimi';

const mocks = vi.hoisted(() => ({
  connect: vi.fn(),
  close: vi.fn(),
  closeSession: vi.fn(),
  sendPrompt: vi.fn(),
  cancel: vi.fn(),
  respondPermission: vi.fn(),
  options: null as {
    url: string;
    prepare?: { url: string; fresh: boolean };
    onControl: (control: KimiControl) => void;
    onStatus: (status: KimiStatus) => void;
  } | null,
}));

vi.mock('../lib/kimi', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/kimi')>();
  return {
    ...actual,
    KimiClient: class {
      constructor(options: NonNullable<typeof mocks.options>) {
        mocks.options = options;
      }
      connect = mocks.connect;
      close = mocks.close;
      closeSession = mocks.closeSession;
      sendPrompt = mocks.sendPrompt;
      cancel = mocks.cancel;
      respondPermission = mocks.respondPermission;
    },
  };
});

beforeEach(() => {
  vi.clearAllMocks();
  mocks.options = null;
  mocks.closeSession.mockReturnValue(true);
  mocks.sendPrompt.mockReturnValue(true);
  mocks.cancel.mockReturnValue(true);
  mocks.respondPermission.mockReturnValue(true);
});

function renderTerminal(enabled = true) {
  return render(<KimiTerminal pr={{ repo: 'acme/orbit', number: 42 }} enabled={enabled} theme="dark" />);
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

function emit(control: KimiControl) {
  act(() => mocks.options?.onControl(control));
}

function readyWith(initial: KimiSnapshot) {
  act(() => mocks.options?.onStatus('ready'));
  emit({ type: 'snapshot', snapshot: initial });
}

describe('KimiTerminal structured ACP session', () => {
  it('uses a query-free WebSocket and fresh only after New session confirmation', () => {
    const view = renderTerminal();
    const path = '/api/v1/prs/acme/orbit/42/kimi';
    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = `${protocol}//${window.location.host}${path}`;

    expect(mocks.options).toMatchObject({ url, prepare: { url: `${path}/prepare`, fresh: false } });
    fireEvent.click(view.getByRole('button', { name: 'New session' }));
    expect(view.getByRole('alert')).toHaveTextContent('Start a fresh Kimi session?');
    expect(mocks.connect).toHaveBeenCalledTimes(1);

    fireEvent.click(view.getByRole('button', { name: 'Start fresh' }));

    expect(mocks.options).toMatchObject({ url, prepare: { url: `${path}/prepare`, fresh: true } });
    expect(mocks.connect).toHaveBeenCalledTimes(2);
    expect(view.queryByRole('alert')).not.toBeInTheDocument();
  });

  it('renders snapshot and live entries in id order while replacing duplicate ids', () => {
    const view = renderTerminal();
    readyWith(snapshot({
      entries: [
        { id: 2, kind: 'assistant', text: 'Old answer' },
        { id: 1, kind: 'user', text: 'Review this' },
        { id: 2, kind: 'assistant', text: 'Updated answer' },
      ],
    }));

    emit({ type: 'entry', entry: { id: 4, kind: 'tool', text: 'Read src/lib.rs', status: 'completed', toolCallId: 'tool-1', detail: { path: 'src/lib.rs' } } });
    emit({ type: 'entry', entry: { id: 3, kind: 'thought', text: 'Check the implementation' } });
    emit({ type: 'entry', entry: { id: 5, kind: 'plan', text: '1. Inspect\n2. Fix' } });
    emit({ type: 'entry', entry: { id: 6, kind: 'status', text: 'Turn complete', status: 'done' } });

    const ids = Array.from(view.container.querySelectorAll('[data-entry-id]')).map((entry) => entry.getAttribute('data-entry-id'));
    expect(ids).toEqual(['1', '2', '3', '4', '5', '6']);
    expect(screen.getByText('Updated answer')).toBeInTheDocument();
    expect(screen.queryByText('Old answer')).not.toBeInTheDocument();
    expect(screen.getByText('Check the implementation')).toBeInTheDocument();
    expect(screen.getByText('Read src/lib.rs')).toHaveClass('kimi-entry__text');
    expect(screen.getByText('tool-1')).toBeInTheDocument();
    const plan = view.container.querySelector('[data-entry-id="5"] .kimi-entry__text');
    expect(plan).toHaveClass('kimi-entry__text');
    expect(plan?.textContent).toBe('1. Inspect\n2. Fix');
    expect(screen.getByText('Turn complete')).toBeInTheDocument();
  });

  it('replaces state from a reconnect snapshot without duplicating replayed entries', () => {
    const view = renderTerminal();
    const initial = snapshot({ entries: [{ id: 1, kind: 'user', text: 'Hello' }, { id: 2, kind: 'assistant', text: 'Hi' }] });
    readyWith(initial);
    emit({ type: 'entry', entry: { id: 3, kind: 'thought', text: 'Transient local event' } });

    fireEvent.click(screen.getByRole('button', { name: 'Disconnect' }));
    expect(mocks.close).toHaveBeenCalled();
    expect(mocks.closeSession).not.toHaveBeenCalled();
    expect(mocks.sendPrompt).not.toHaveBeenCalled();
    act(() => mocks.options?.onStatus('disconnected'));
    fireEvent.click(screen.getByRole('button', { name: 'Reconnect' }));
    readyWith(initial);

    expect(mocks.options?.prepare?.fresh).toBe(false);
    expect(view.container.querySelectorAll('[data-entry-id]')).toHaveLength(2);
    expect(screen.getAllByText('Hello')).toHaveLength(1);
    expect(screen.getAllByText('Hi')).toHaveLength(1);
    expect(screen.queryByText('Transient local event')).not.toBeInTheDocument();
  });

  it('rejects empty prompts and sends a non-empty composer prompt once', () => {
    renderTerminal();
    readyWith(snapshot());
    const composer = screen.getByLabelText('Message Kimi');

    fireEvent.change(composer, { target: { value: ' \n ' } });
    expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled();
    fireEvent.submit(composer.closest('form')!);
    expect(mocks.sendPrompt).not.toHaveBeenCalled();

    fireEvent.change(composer, { target: { value: '  Review this PR  ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));

    expect(mocks.sendPrompt).toHaveBeenCalledTimes(1);
    expect(mocks.sendPrompt).toHaveBeenCalledWith('  Review this PR  ');
    expect(composer).toHaveValue('');
  });

  it('replaces Send with Cancel while a turn is active', () => {
    renderTerminal();
    readyWith(snapshot({ status: 'running', turnActive: true }));

    expect(screen.queryByRole('button', { name: 'Send' })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(mocks.cancel).toHaveBeenCalledTimes(1);

    emit({ type: 'turn', active: false, stopReason: 'cancelled' });
    expect(screen.getByRole('button', { name: 'Send' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Cancel' })).not.toBeInTheDocument();
    expect(screen.getByText('Last turn: cancelled')).toBeInTheDocument();
  });

  it('sends inline permission choices and removes the request when resolved', () => {
    renderTerminal();
    readyWith(snapshot());
    emit({ type: 'permission', permission: {
      id: 'request-1',
      toolCall: { tool: 'shell', command: 'npm test' },
      options: [{ id: 'allow', label: 'Allow once', kind: 'allow' }, { id: 'deny', label: 'Deny', kind: 'reject' }],
    } });

    expect(screen.getByRole('region', { name: 'Permission request' })).toHaveTextContent('npm test');
    fireEvent.click(screen.getByRole('button', { name: 'Allow once' }));
    expect(mocks.respondPermission).toHaveBeenCalledWith('request-1', 'allow');

    emit({ type: 'permission_resolved', id: 'request-1' });
    expect(screen.queryByRole('region', { name: 'Permission request' })).not.toBeInTheDocument();
  });

  it('shows session status and server errors', () => {
    renderTerminal();
    readyWith(snapshot({ status: 'recovering' }));
    expect(viewStatus()).toHaveTextContent('recovering');

    emit({ type: 'status', status: 'error', error: 'ACP process failed' });
    expect(viewStatus()).toHaveTextContent('error');
    expect(screen.getByRole('status')).toHaveTextContent('ACP process failed');
  });

  it('preserves snapshot errors through the ready control', () => {
    renderTerminal();
    readyWith(snapshot({ status: 'error', error: 'session/load failed' }));
    emit({ type: 'ready' });

    expect(screen.getByRole('status')).toHaveTextContent('session/load failed');
  });

  it('stops the server session only through Stop session', () => {
    renderTerminal();
    act(() => mocks.options?.onStatus('ready'));

    fireEvent.click(screen.getByRole('button', { name: 'Stop session' }));

    expect(mocks.closeSession).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('status')).toHaveTextContent('The server-side Kimi session was stopped.');
  });

  it('renders text and detail without interpreting HTML and truncates large detail', () => {
    const view = renderTerminal();
    const html = '<img src="x" onerror="alert(1)">';
    readyWith(snapshot({ entries: [{
      id: 1,
      kind: 'tool',
      text: html,
      detail: { html: '<script>alert(1)</script>', payload: 'x'.repeat(4100) },
    }] }));

    expect(screen.getByText(html)).toHaveClass('kimi-entry__text');
    expect(view.container.querySelector('.kimi-entry__text img')).not.toBeInTheDocument();
    expect(view.container.querySelector('script')).not.toBeInTheDocument();
    expect(view.container.querySelector('.kimi-entry__detail')).toHaveTextContent('<script>alert(1)</script>');
    expect(view.container.querySelector('.kimi-entry__detail')).toHaveTextContent('… truncated');
  });

  it('keeps the disabled fallback and does not connect', () => {
    renderTerminal(false);

    expect(screen.getByRole('heading', { name: 'Kimi session is not enabled' })).toBeInTheDocument();
    expect(mocks.connect).not.toHaveBeenCalled();
  });
});

function viewStatus() {
  return document.querySelector('.terminal-status')!;
}
