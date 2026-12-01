import { FitAddon } from '@xterm/addon-fit';
import { Terminal } from '@xterm/xterm';
import { Plug, RefreshCw, RotateCcw, SquareTerminal, Unplug, X } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import type { PrKey } from '../types';
import { isValidTerminalSize, KimiClient } from '../lib/kimi';
import type { KimiStatus } from '../lib/kimi';
import '@xterm/xterm/css/xterm.css';

interface KimiTerminalProps {
  pr: PrKey;
  enabled: boolean;
  theme: 'dark' | 'light';
}

const darkTheme = { background: '#0b0e14', foreground: '#d9e0ec', cursor: '#a78bfa', selectionBackground: '#334155' };
const lightTheme = { background: '#f8fafc', foreground: '#1e293b', cursor: '#7c3aed', selectionBackground: '#dbeafe' };

export function KimiTerminal({ pr, enabled, theme }: KimiTerminalProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const terminalRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const clientRef = useRef<KimiClient | null>(null);
  const freshRef = useRef(false);
  const [status, setStatus] = useState<KimiStatus>('idle');
  const [message, setMessage] = useState<string | null>(null);
  const [confirmFresh, setConfirmFresh] = useState(false);

  const fitTerminal = useCallback(() => {
    const container = containerRef.current;
    const terminal = terminalRef.current;
    const fit = fitRef.current;
    if (!container || !terminal || !fit || container.clientWidth <= 0 || container.clientHeight <= 0) return;
    const dimensions = fit.proposeDimensions();
    if (!dimensions || !isValidTerminalSize(dimensions.cols, dimensions.rows)) return;
    fit.fit();
    clientRef.current?.resize(terminal.cols, terminal.rows);
  }, []);

  const connect = useCallback((fresh = freshRef.current) => {
    if (!enabled) return;
    freshRef.current = fresh;
    setMessage(null);
    setConfirmFresh(false);
    clientRef.current?.close();
    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const repo = pr.repo.split('/').map(encodeURIComponent).join('/');
    const path = `/api/v1/prs/${repo}/${pr.number}/kimi`;
    const url = `${protocol}//${window.location.host}${path}?fresh=0`;
    const client = new KimiClient({
      url,
      prepare: { url: `${path}/prepare`, fresh },
      onData: (data) => terminalRef.current?.write(data),
      onControl: (control) => {
        if (control.type === 'ready') {
          setMessage(null);
          requestAnimationFrame(() => {
            if (clientRef.current === client) fitTerminal();
          });
        } else if (control.type === 'error') {
          setMessage(control.message ?? control.text ?? 'The terminal reported an error.');
        } else if (control.type === 'exit') {
          setMessage(`Terminal session exited${typeof control.code === 'number' ? ` with code ${control.code}` : ''}. Reconnect to resume or start a new session.`);
        }
      },
      onStatus: setStatus,
    });
    clientRef.current = client;
    client.connect();
  }, [enabled, fitTerminal, pr.number, pr.repo]);

  useEffect(() => {
    if (!containerRef.current || !enabled) return;
    const container = containerRef.current;
    const terminal = new Terminal({
      cursorBlink: true,
      fontFamily: '"JetBrains Mono", "Cascadia Code", Consolas, monospace',
      fontSize: 13,
      lineHeight: 1.35,
      scrollback: 5000,
      theme: theme === 'dark' ? darkTheme : lightTheme,
    });
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.open(container);
    terminalRef.current = terminal;
    fitRef.current = fit;
    fitTerminal();
    terminal.writeln('\x1b[2mPR Desk · Kimi terminal\x1b[0m');
    const input = terminal.onData((data) => clientRef.current?.send(data));
    let resizeFrame = 0;
    let observedWidth = 0;
    let observedHeight = 0;
    const resizeObserver = new ResizeObserver(() => {
      const width = container.clientWidth;
      const height = container.clientHeight;
      if (!width || !height || (width === observedWidth && height === observedHeight)) return;
      observedWidth = width;
      observedHeight = height;
      if (resizeFrame) cancelAnimationFrame(resizeFrame);
      resizeFrame = requestAnimationFrame(() => {
        resizeFrame = 0;
        fitTerminal();
      });
    });
    resizeObserver.observe(container);
    connect(false);
    return () => {
      resizeObserver.disconnect();
      if (resizeFrame) cancelAnimationFrame(resizeFrame);
      input.dispose();
      clientRef.current?.close();
      clientRef.current = null;
      terminal.dispose();
      terminalRef.current = null;
      fitRef.current = null;
    };
  }, [connect, enabled, fitTerminal]);

  useEffect(() => {
    if (terminalRef.current) terminalRef.current.options.theme = theme === 'dark' ? darkTheme : lightTheme;
  }, [theme]);

  if (!enabled) {
    return <div className="empty-state empty-state--tab"><span className="empty-state__icon"><SquareTerminal size={27} /></span><h3>Kimi terminal is not enabled</h3><p>Enable Kimi in the server configuration to use an interactive terminal for this pull request. No credentials are configured or shown here.</p></div>;
  }

  const connected = status === 'ready' || status === 'connecting';
  return (
    <section className="kimi-panel">
      <div className="kimi-toolbar">
        <div><SquareTerminal size={16} /><strong>Kimi terminal</strong><span className={`terminal-status terminal-status--${status}`}><span className="status-dot" />{status}</span></div>
        <div>
          {connected ? <button className="button button--small" onClick={() => clientRef.current?.close()}><Unplug size={14} /> Disconnect</button> : <button className="button button--small" onClick={() => connect()}><Plug size={14} /> {status === 'idle' ? 'Connect' : 'Reconnect'}</button>}
          {connected && <button className="button button--small" onClick={() => { if (clientRef.current?.closeSession()) setMessage('The server-side terminal session was stopped.'); }}><X size={14} /> Stop session</button>}
          <button className="button button--small" onClick={() => setConfirmFresh(true)} disabled={status === 'connecting'}><RotateCcw size={14} /> New session</button>
        </div>
      </div>
      {confirmFresh && <div className="fresh-confirm" role="alert"><div><strong>Start a fresh Kimi session?</strong><p>The current server-side terminal process will be replaced.</p></div><button className="button button--danger button--small" onClick={() => connect(true)}><RefreshCw size={14} /> Start fresh</button><button className="icon-button" aria-label="Cancel new session" onClick={() => setConfirmFresh(false)}><X size={16} /></button></div>}
      {message && <div className={`terminal-message ${status === 'error' ? 'terminal-message--error' : ''}`} role="status">{message}</div>}
      <div className="terminal-host" ref={containerRef} onClick={() => terminalRef.current?.focus()} />
      <div className="kimi-footer"><span>Input is sent as binary terminal data</span><span>Disconnecting preserves the server session</span></div>
    </section>
  );
}
