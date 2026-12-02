import {
  Bell,
  BellOff,
  Check,
  CheckCheck,
  ExternalLink,
  GitPullRequest,
  Inbox,
  ListPlus,
  RefreshCw,
} from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import type { InboxPage, InboxRow, WorkbenchViewState } from '../types';
import { formatRelativeTime, notificationPrKey, safeExternalUrl } from '../lib/utils';
import { loadingView, readyView } from '../state/viewState';
import { AsyncSection } from './AsyncSection';

interface InboxPanelProps {
  inbox: InboxPage | null;
  loading: boolean;
  view?: WorkbenchViewState;
  pending: Set<string>;
  selectedId?: string | number | null;
  onPreview?: (row: InboxRow) => void;
  onOpen?: (row: InboxRow) => void;
  onRefresh: (options: { all?: boolean; more?: boolean }) => void;
  onRead: (row: InboxRow) => void;
  onReadAll: () => void;
  onAddReview: (row: InboxRow) => void;
  onRetry?: () => void;
}

const ALL_REPOSITORIES = '';

export function InboxPanel({ inbox, loading, view, pending, selectedId, onPreview, onOpen, onRefresh, onRead, onReadAll, onAddReview, onRetry }: InboxPanelProps) {
  const [modeOverride, setModeOverride] = useState<boolean | null>(null);
  const [repository, setRepository] = useState(ALL_REPOSITORIES);
  const [confirmingReadAll, setConfirmingReadAll] = useState(false);
  const unreadOnly = modeOverride ?? (inbox ? !inbox.all : false);
  const allRows = useMemo(() => inbox?.rows ?? [], [inbox?.rows]);
  const repositories = useMemo(
    () => [...new Set(allRows.map((row) => row.repo))].sort((a, b) => a.localeCompare(b)),
    [allRows],
  );
  const repositoryRows = repository === ALL_REPOSITORIES ? allRows : allRows.filter((row) => row.repo === repository);
  const rows = repositoryRows.filter((row) => !unreadOnly || row.unread);
  const unread = repositoryRows.filter((row) => row.unread).length;
  const globalUnread = allRows.filter((row) => row.unread).length;
  const state = view ?? (loading && !inbox ? loadingView(false) : readyView(Boolean(inbox?.rows.length)));

  useEffect(() => {
    setModeOverride(null);
  }, [inbox?.all]);

  useEffect(() => {
    if (repository !== ALL_REPOSITORIES && !repositories.includes(repository)) setRepository(ALL_REPOSITORIES);
  }, [repositories, repository]);

  useEffect(() => {
    if (!confirmingReadAll) return;
    const timer = setTimeout(() => setConfirmingReadAll(false), 3000);
    return () => clearTimeout(timer);
  }, [confirmingReadAll]);

  function selectMode(nextUnreadOnly: boolean) {
    if (nextUnreadOnly === unreadOnly) return;
    setModeOverride(nextUnreadOnly);
    onRefresh({ all: !nextUnreadOnly });
  }

  function readAll() {
    if (!confirmingReadAll) {
      setConfirmingReadAll(true);
      return;
    }
    setConfirmingReadAll(false);
    onReadAll();
  }

  function filteredEmpty() {
    return <div className="empty-state empty-state--large"><span className="empty-state__icon">{unreadOnly ? <BellOff size={28} /> : <Inbox size={28} />}</span><h3>{repository !== ALL_REPOSITORIES ? `No notifications in ${repository}` : unreadOnly ? 'You’re all caught up' : 'Your inbox is empty'}</h3><p>{repository !== ALL_REPOSITORIES ? unreadOnly ? 'There are no unread notifications for this repository.' : 'There are no notifications for this repository in the loaded results.' : unreadOnly ? 'No unread notifications in this view.' : 'Refresh to fetch your latest GitHub notifications.'}</p></div>;
  }

  return (
    <main className="inbox-view">
      <div className="inbox-view__header">
        <div><span className="eyebrow">GitHub notifications</span><h1>Your inbox</h1><p>Keep up with review requests, mentions, and updates without losing your place.</p></div>
        <div className="inbox-view__actions"><button className={`button ${confirmingReadAll ? 'button--danger' : ''}`} onClick={readAll} disabled={!globalUnread || pending.has('inbox-read-all')}><CheckCheck size={16} /> {confirmingReadAll ? 'Confirm mark all read?' : 'Mark all read'}</button><button className="button button--primary" onClick={() => onRefresh({ all: !unreadOnly })} disabled={pending.has('inbox-refresh')}><RefreshCw size={16} className={pending.has('inbox-refresh') || inbox?.loading ? 'spin' : ''} /> Refresh</button></div>
      </div>
      <div className="inbox-toolbar"><div className="segmented"><button className={!unreadOnly ? 'is-active' : ''} aria-pressed={!unreadOnly} onClick={() => selectMode(false)} disabled={pending.has('inbox-refresh')}>All <span>{repositoryRows.length}</span></button><button className={unreadOnly ? 'is-active' : ''} aria-pressed={unreadOnly} onClick={() => selectMode(true)} disabled={pending.has('inbox-refresh')}>Unread <span>{unread}</span></button></div><select className="inbox-repo-filter" aria-label="Filter by repository" value={repository} onChange={(event) => setRepository(event.target.value)}><option value={ALL_REPOSITORIES}>All repositories</option>{repositories.map((repo) => <option key={repo} value={repo}>{repo}</option>)}</select><span className="muted">Page {inbox?.page ?? 1}</span></div>
      <AsyncSection state={state} emptyTitle="No notifications" emptyHint="Your GitHub inbox is empty." emptyIcon={<Inbox size={28} />} onRetry={onRetry}>
        <section className="inbox-list" aria-label="Notifications">
          {rows.length === 0 ? filteredEmpty() : rows.map((row) => {
            const url = safeExternalUrl(row.url);
            const key = notificationPrKey(row);
            return (
              <article
                className={`inbox-row ${row.unread ? 'is-unread' : ''} ${selectedId !== null && selectedId !== undefined && String(selectedId) === String(row.id) ? 'is-selected' : ''}`}
                key={String(row.id)}
                data-notification-id={String(row.id)}
                tabIndex={0}
                aria-selected={selectedId !== null && selectedId !== undefined && String(selectedId) === String(row.id)}
                onClick={() => onPreview?.(row)}
                onKeyDown={(event) => {
                  if (event.key === 'Enter' && event.target === event.currentTarget) {
                    event.preventDefault();
                    if (onOpen && selectedId !== null && selectedId !== undefined && String(selectedId) === String(row.id)) onOpen(row);
                    else onPreview?.(row);
                  }
                }}
              >
                <span className={`inbox-row__kind ${row.unread ? 'is-unread' : ''}`}>{row.kind === 'PullRequest' ? <GitPullRequest size={17} /> : <Bell size={17} />}</span>
                <div className="inbox-row__body">
                  <div className="inbox-row__overline"><strong>{row.repo}</strong><span>{row.kind}</span><span>{row.reason}</span></div>
                  <div className="inbox-row__title"><span>{row.title}</span></div>
                  <div className="inbox-row__meta"><span className={`status-badge status-badge--${row.state === 'open' ? 'good' : row.state === 'merged' ? 'merged' : row.state === 'closed' ? 'bad' : 'neutral'}`}>{row.state || 'Unknown'}</span><time title={row.updated_at}>{formatRelativeTime(row.updated_at)}</time>{row.added && <span className="board-label">In review queue</span>}</div>
                </div>
                <div className="inbox-row__actions">
                  {url && <a className="icon-button" href={url} target="_blank" rel="noreferrer" title="Open on GitHub" aria-label={`Open ${row.title} on GitHub`} onClick={(event) => event.stopPropagation()}><ExternalLink size={15} /></a>}
                  {key && !row.added && <button className="button button--small" title="Add to queue" aria-label="Add to queue" onClick={(event) => { event.stopPropagation(); onAddReview(row); }} disabled={pending.has(`inbox-add-${row.id}`)}><ListPlus size={15} /> Add to queue</button>}
                  {row.unread && <button className="icon-button" title="Mark as read" aria-label={`Mark ${row.title} as read`} onClick={(event) => { event.stopPropagation(); onRead(row); }} disabled={pending.has(`inbox-read-${row.id}`)}><Check size={16} /></button>}
                </div>
              </article>
            );
          })}
        </section>
        {inbox?.has_more && <div className="inbox-more"><button className="button" onClick={() => onRefresh({ more: true })} disabled={pending.has('inbox-refresh') || inbox.loading}>Load more notifications</button></div>}
      </AsyncSection>
    </main>
  );
}
