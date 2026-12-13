import {
  Brain,
  Info,
  ListChecks,
  MessageSquareText,
  Plug,
  RefreshCw,
  RotateCcw,
  Send,
  ShieldQuestion,
  Square,
  SquareTerminal,
  Unplug,
  UserRound,
  Wrench,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import type { PrKey } from '../types';
import { KimiClient } from '../lib/kimi';
import type { KimiControl, KimiEntry, KimiPermission, KimiSessionStatus, KimiSnapshot, KimiStatus } from '../lib/kimi';

interface KimiTerminalProps {
  pr: PrKey;
  enabled: boolean;
  theme: 'dark' | 'light';
}

interface SessionView {
  sessionId: string | null;
  status: KimiSessionStatus | null;
  turnActive: boolean;
  stopReason: string | null;
  entries: KimiEntry[];
  permissions: KimiPermission[];
}

const emptySession: SessionView = {
  sessionId: null,
  status: null,
  turnActive: false,
  stopReason: null,
  entries: [],
  permissions: [],
};

const entryLabels: Record<KimiEntry['kind'], string> = {
  user: 'You',
  assistant: 'Kimi',
  thought: 'Thinking',
  tool: 'Tool call',
  plan: 'Plan',
  status: 'Session update',
};

function entryOrder(id: KimiEntry['id']): number {
  if (typeof id === 'number') return id;
  const suffix = id.slice(id.lastIndexOf(':') + 1);
  const order = Number(suffix);
  return Number.isFinite(order) ? order : Number.MAX_SAFE_INTEGER;
}

function upsertById<T extends { id: KimiEntry['id'] }>(items: T[], item: T): T[] {
  const next = items.filter((current) => current.id !== item.id);
  next.push(item);
  return next.sort((left, right) => entryOrder(left.id) - entryOrder(right.id));
}

function snapshotView(snapshot: KimiSnapshot): SessionView {
  return {
    sessionId: snapshot.sessionId ?? null,
    status: snapshot.status,
    turnActive: snapshot.turnActive,
    stopReason: snapshot.stopReason ?? null,
    entries: snapshot.entries.reduce<KimiEntry[]>((entries, entry) => upsertById(entries, entry), []),
    permissions: snapshot.permissions.filter((permission, index, permissions) => (
      permissions.findIndex((current) => current.id === permission.id) === index
    )),
  };
}

function detailText(detail: unknown, limit = 4000): string | null {
  if (detail === undefined) return null;
  let text: string;
  try {
    text = JSON.stringify(detail) ?? String(detail);
  } catch {
    text = String(detail);
  }
  return text.length > limit ? `${text.slice(0, limit)}\n… truncated` : text;
}

function EntryIcon({ kind }: { kind: KimiEntry['kind'] }) {
  if (kind === 'user') return <UserRound size={15} />;
  if (kind === 'assistant') return <MessageSquareText size={15} />;
  if (kind === 'thought') return <Brain size={15} />;
  if (kind === 'tool') return <Wrench size={15} />;
  if (kind === 'plan') return <ListChecks size={15} />;
  return <Info size={15} />;
}

function TimelineEntry({ entry }: { entry: KimiEntry }) {
  const detail = detailText(entry.detail);
  return (
    <article className={`kimi-entry kimi-entry--${entry.kind}`} data-entry-id={entry.id}>
      <div className="kimi-entry__icon" aria-hidden="true"><EntryIcon kind={entry.kind} /></div>
      <div className="kimi-entry__content">
        <div className="kimi-entry__meta">
          <strong>{entryLabels[entry.kind]}</strong>
          {entry.status && <span className="kimi-entry__status">{entry.status}</span>}
          {entry.toolCallId && <code>{entry.toolCallId}</code>}
        </div>
        {entry.text && <div className="kimi-entry__text">{entry.text}</div>}
        {detail !== null && <pre className="kimi-entry__detail">{detail}</pre>}
      </div>
    </article>
  );
}

export function KimiTerminal({ pr, enabled }: KimiTerminalProps) {
  const clientRef = useRef<KimiClient | null>(null);
  const timelineRef = useRef<HTMLDivElement>(null);
  const [status, setStatus] = useState<KimiStatus>('idle');
  const [session, setSession] = useState<SessionView>(emptySession);
  const [message, setMessage] = useState<string | null>(null);
  const [confirmFresh, setConfirmFresh] = useState(false);
  const [draft, setDraft] = useState('');

  const connect = useCallback((fresh = false) => {
    if (!enabled) return;
    setMessage(null);
    setConfirmFresh(false);
    if (fresh) setSession(emptySession);
    clientRef.current?.close();
    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const repo = pr.repo.split('/').map(encodeURIComponent).join('/');
    const path = `/api/v1/prs/${repo}/${pr.number}/kimi`;
    const url = `${protocol}//${window.location.host}${path}`;
    const client = new KimiClient({
      url,
      prepare: { url: `${path}/prepare`, fresh },
      onControl: (control: KimiControl) => {
        if (clientRef.current !== client) return;
        if (control.type === 'snapshot') {
          setSession(snapshotView(control.snapshot));
          setMessage(control.snapshot.error ?? null);
        } else if (control.type === 'entry') {
          setSession((current) => ({ ...current, entries: upsertById(current.entries, control.entry) }));
        } else if (control.type === 'status') {
          setSession((current) => ({ ...current, status: control.status }));
          setMessage(control.error ?? null);
        } else if (control.type === 'turn') {
          setSession((current) => ({
            ...current,
            turnActive: control.active,
            stopReason: control.stopReason ?? null,
          }));
        } else if (control.type === 'permission') {
          setSession((current) => ({
            ...current,
            permissions: [
              ...current.permissions.filter((permission) => permission.id !== control.permission.id),
              control.permission,
            ],
          }));
        } else if (control.type === 'permission_resolved') {
          setSession((current) => ({
            ...current,
            permissions: current.permissions.filter((permission) => permission.id !== control.id),
          }));
        } else if (control.type === 'error') {
          setMessage(control.message);
        }
      },
      onStatus: (nextStatus) => {
        if (clientRef.current === client) setStatus(nextStatus);
      },
    });
    clientRef.current = client;
    client.connect();
  }, [enabled, pr.number, pr.repo]);

  useEffect(() => {
    if (!enabled) return;
    connect(false);
    return () => {
      clientRef.current?.close();
      clientRef.current = null;
    };
  }, [connect, enabled]);

  useEffect(() => {
    const timeline = timelineRef.current;
    if (timeline) timeline.scrollTop = timeline.scrollHeight;
  }, [session.entries, session.permissions]);

  if (!enabled) {
    return <div className="empty-state empty-state--tab"><span className="empty-state__icon"><SquareTerminal size={27} /></span><h3>Kimi session is not enabled</h3><p>Enable Kimi in the server configuration to use a structured ACP session for this pull request. No credentials are configured or shown here.</p></div>;
  }

  const connected = status === 'ready' || status === 'connecting';
  const displayStatus = status === 'ready' && session.status ? session.status : status;
  const canSend = status === 'ready'
    && (session.status === 'ready' || session.status === 'running')
    && !session.turnActive
    && Boolean(draft.trim());

  function submitPrompt(event: FormEvent) {
    event.preventDefault();
    if (!canSend) return;
    if (clientRef.current?.sendPrompt(draft)) {
      setDraft('');
      setMessage(null);
    } else {
      setMessage('Reconnect to send this message.');
    }
  }

  return (
    <section className="kimi-panel" aria-label="Kimi ACP session">
      <div className="kimi-toolbar">
        <div><SquareTerminal size={16} /><strong>Kimi ACP</strong><span className={`terminal-status terminal-status--${displayStatus}`}><span className="status-dot" />{displayStatus}</span></div>
        <div className="kimi-toolbar__actions">
          {connected ? <button className="button button--small" onClick={() => { clientRef.current?.close(); setMessage('Disconnected. The server-side session is preserved.'); }}><Unplug size={14} /> Disconnect</button> : <button className="button button--small" onClick={() => connect(false)}><Plug size={14} /> {status === 'idle' ? 'Connect' : 'Reconnect'}</button>}
          {connected && <button className="button button--small" onClick={() => { if (clientRef.current?.closeSession()) setMessage('The server-side Kimi session was stopped.'); }}><X size={14} /> Stop session</button>}
          <button className="button button--small" onClick={() => setConfirmFresh(true)} disabled={status === 'connecting'}><RotateCcw size={14} /> New session</button>
        </div>
      </div>
      {confirmFresh && <div className="fresh-confirm" role="alert"><div><strong>Start a fresh Kimi session?</strong><p>The current server-side ACP session and its conversation will be replaced.</p></div><button className="button button--danger button--small" onClick={() => connect(true)}><RefreshCw size={14} /> Start fresh</button><button className="icon-button" aria-label="Cancel new session" onClick={() => setConfirmFresh(false)}><X size={16} /></button></div>}
      {message && <div className={`terminal-message ${status === 'error' || session.status === 'error' ? 'terminal-message--error' : ''}`} role="status">{message}</div>}

      <div className="kimi-timeline" ref={timelineRef} role="log" aria-label="Kimi session timeline" aria-live="polite">
        {session.entries.length === 0 && session.permissions.length === 0 ? (
          <div className="kimi-timeline__empty"><MessageSquareText size={25} /><strong>{status === 'connecting' ? 'Connecting to Kimi…' : 'No session activity yet'}</strong><p>Messages, thinking, tool calls, plans, and permission requests will appear here.</p></div>
        ) : session.entries.map((entry) => <TimelineEntry key={entry.id} entry={entry} />)}
        {session.permissions.map((permission) => {
          const toolCall = detailText(permission.toolCall, 1600);
          return (
            <section className="kimi-permission" key={permission.id} aria-label="Permission request">
              <div className="kimi-permission__heading"><ShieldQuestion size={17} /><strong>Permission required</strong></div>
              {toolCall !== null && <pre>{toolCall}</pre>}
              <div className="kimi-permission__actions">
                {permission.options.map((option) => <button className={`button button--small kimi-permission__option kimi-permission__option--${option.kind ?? 'default'}`} key={option.id} title={option.kind} onClick={() => { if (!clientRef.current?.respondPermission(permission.id, option.id)) setMessage('Reconnect to respond to this permission request.'); }}>{option.label}</button>)}
              </div>
            </section>
          );
        })}
      </div>

      <form className="kimi-composer" onSubmit={submitPrompt}>
        <textarea aria-label="Message Kimi" placeholder="Ask Kimi about this pull request…" rows={3} value={draft} onChange={(event) => setDraft(event.target.value)} onKeyDown={(event) => { if (event.key === 'Enter' && !event.shiftKey) { event.preventDefault(); event.currentTarget.form?.requestSubmit(); } }} />
        <div className="kimi-composer__actions">
          <span>{session.turnActive ? 'Kimi is working…' : session.stopReason ? `Last turn: ${session.stopReason}` : 'Enter to send · Shift+Enter for a new line'}</span>
          {session.turnActive ? <button type="button" className="button button--small" disabled={status !== 'ready'} onClick={() => { if (!clientRef.current?.cancel()) setMessage('Reconnect to cancel this turn.'); }}><Square size={13} /> Cancel</button> : <button type="submit" className="button button--small button--primary" disabled={!canSend}><Send size={14} /> Send</button>}
        </div>
      </form>
      <div className="kimi-footer"><span>{session.sessionId ? `Session ${session.sessionId}` : 'Structured ACP session'}</span><span>Disconnecting preserves the server session</span></div>
    </section>
  );
}
