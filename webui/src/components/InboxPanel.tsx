import {
  BellOff,
  Check,
  CheckCheck,
  ExternalLink,
  GitPullRequest,
  Inbox,
  ListPlus,
  RefreshCw,
} from 'lucide-react';
import { useEffect, useState } from 'react';
import type { InboxPage, InboxRow } from '../types';
import { formatRelativeTime, safeExternalUrl } from '../lib/utils';

interface InboxPanelProps {
  inbox: InboxPage | null;
  loading: boolean;
  pending: Set<string>;
  onRefresh: (options: { all?: boolean; more?: boolean }) => void;
  onRead: (row: InboxRow) => void;
  onReadAll: () => void;
  onAddReview: (row: InboxRow) => void;
}

export function InboxPanel({ inbox, loading, pending, onRefresh, onRead, onReadAll, onAddReview }: InboxPanelProps) {
  const [modeOverride, setModeOverride] = useState<boolean | null>(null);
  const unreadOnly = modeOverride ?? (inbox ? !inbox.all : false);
  const rows = (inbox?.rows ?? []).filter((row) => !unreadOnly || row.unread);
  const unread = (inbox?.rows ?? []).filter((row) => row.unread).length;

  useEffect(() => {
    setModeOverride(null);
  }, [inbox?.all]);

  function selectMode(nextUnreadOnly: boolean) {
    if (nextUnreadOnly === unreadOnly) return;
    setModeOverride(nextUnreadOnly);
    onRefresh({ all: !nextUnreadOnly });
  }
  return (
    <main className="inbox-view">
      <div className="inbox-view__header">
        <div><span className="eyebrow">GitHub notifications</span><h1>Your inbox</h1><p>Keep up with review requests, mentions, and updates without losing your place.</p></div>
        <div className="inbox-view__actions"><button className="button" onClick={onReadAll} disabled={!unread || pending.has('inbox-read-all')}><CheckCheck size={16} /> Mark all read</button><button className="button button--primary" onClick={() => onRefresh({ all: !unreadOnly })} disabled={pending.has('inbox-refresh')}><RefreshCw size={16} className={pending.has('inbox-refresh') || inbox?.loading ? 'spin' : ''} /> Refresh</button></div>
      </div>
      <div className="inbox-toolbar"><div className="segmented"><button className={!unreadOnly ? 'is-active' : ''} aria-pressed={!unreadOnly} onClick={() => selectMode(false)}>All <span>{inbox?.rows.length ?? 0}</span></button><button className={unreadOnly ? 'is-active' : ''} aria-pressed={unreadOnly} onClick={() => selectMode(true)}>Unread <span>{unread}</span></button></div><span className="muted">Page {inbox?.page ?? 1}</span></div>
      <section className="inbox-list" aria-label="Notifications">
        {loading && !inbox ? <div className="centered-state"><RefreshCw className="spin" size={24} /><p>Loading notifications…</p></div> : rows.length === 0 ? <div className="empty-state empty-state--large"><span className="empty-state__icon">{unreadOnly ? <BellOff size={28} /> : <Inbox size={28} />}</span><h3>{unreadOnly ? 'You’re all caught up' : 'Your inbox is empty'}</h3><p>{unreadOnly ? 'No unread notifications in this view.' : 'Refresh to fetch your latest GitHub notifications.'}</p></div> : rows.map((row) => {
          const url = safeExternalUrl(row.url);
          return (
            <article className={`inbox-row ${row.unread ? 'is-unread' : ''}`} key={String(row.id)}>
              <span className={`inbox-row__kind ${row.unread ? 'is-unread' : ''}`}><GitPullRequest size={17} /></span>
              <div className="inbox-row__body">
                <div className="inbox-row__overline"><strong>{row.repo}</strong><span>{row.kind}</span><span>{row.reason}</span></div>
                <div className="inbox-row__title">{url ? <a href={url} target="_blank" rel="noreferrer" onClick={() => row.unread && onRead(row)}>{row.title}<ExternalLink size={13} /></a> : <span>{row.title}</span>}</div>
                <div className="inbox-row__meta"><span className={`status-badge status-badge--${row.state === 'open' ? 'good' : 'neutral'}`}>{row.state}</span><time>{formatRelativeTime(row.updated_at)}</time>{row.added && <span className="board-label">In review queue</span>}</div>
              </div>
              <div className="inbox-row__actions">
                {!row.added && <button className="button button--small" onClick={() => onAddReview(row)} disabled={pending.has(`inbox-add-${row.id}`)}><ListPlus size={15} /> Add to queue</button>}
                {row.unread && <button className="icon-button" title="Mark as read" aria-label={`Mark ${row.title} as read`} onClick={() => onRead(row)} disabled={pending.has(`inbox-read-${row.id}`)}><Check size={16} /></button>}
              </div>
            </article>
          );
        })}
      </section>
      {inbox?.has_more && <div className="inbox-more"><button className="button" onClick={() => onRefresh({ more: true })} disabled={pending.has('inbox-refresh') || inbox.loading}>Load more notifications</button></div>}
    </main>
  );
}
