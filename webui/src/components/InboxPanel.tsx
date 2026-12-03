import {
  BellOff,
  Check,
  CheckCheck,
  ChevronDown,
  ExternalLink,
  FileCode2,
  Inbox,
  ListPlus,
  RefreshCw,
  X,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { ApiError, api } from '../lib/api';
import { formatRelativeTime, safeExternalUrl } from '../lib/utils';
import type { InboxPage, InboxRow, PrDetail, PrKey } from '../types';
import { Avatar } from './Avatar';
import { DiffViewer } from './DiffViewer';
import './inbox.css';

interface InboxPanelProps {
  inbox: InboxPage | null;
  loading: boolean;
  pending: Set<string>;
  onRefresh: (options: { all?: boolean; more?: boolean }) => void;
  onRead: (row: InboxRow) => void;
  onReadAll: () => void;
  onAddReview: (row: InboxRow) => void;
}

const ALL_REPOSITORIES = '';

const kindLabels: Record<string, string> = {
  PullRequest: 'Pull Request',
  Issue: 'Issue',
  Release: 'Release',
  Discussion: 'Discussion',
  CheckSuite: 'Check Suite',
  Commit: 'Commit',
};

const reasonLabels: Record<string, string> = {
  review_requested: 'Review requested',
  assign: 'Assigned',
  mention: 'Mentioned',
  comment: 'New comment',
  ci_activity: 'CI activity',
  author: 'Author update',
  subscribed: 'Subscribed',
  team_mention: 'Team mention',
  security_alert: 'Security alert',
  state_change: 'State change',
  invitation: 'Repo invitation',
  manual: 'Manual subscription',
};

function notificationPrKey(row: InboxRow): PrKey | null {
  if (row.kind !== 'PullRequest') return null;
  const url = safeExternalUrl(row.url);
  if (!url) return null;
  const lastPart = new URL(url).pathname.split('/').filter(Boolean).at(-1);
  const number = Number(lastPart);
  if (!Number.isSafeInteger(number) || number <= 0) return null;
  return { repo: row.repo, number };
}

function errorMessage(error: unknown): string {
  if (error instanceof ApiError && error.status === 404) {
    return 'This pull request is not in the review queue yet. Add it to load its conversation and files.';
  }
  return error instanceof Error ? error.message : 'Unable to load the notification preview.';
}

export function InboxPanel({ inbox, loading, pending, onRefresh, onRead, onReadAll, onAddReview }: InboxPanelProps) {
  const [modeOverride, setModeOverride] = useState<boolean | null>(null);
  const [repository, setRepository] = useState(ALL_REPOSITORIES);
  const [confirmingReadAll, setConfirmingReadAll] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<'conversation' | 'files'>('conversation');
  const [selectedFile, setSelectedFile] = useState<number | null>(null);
  const [preview, setPreview] = useState<PrDetail | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [previewRevision, setPreviewRevision] = useState(0);
  const previewRequest = useRef(0);

  const unreadOnly = modeOverride ?? (inbox ? !inbox.all : false);
  const allRows = useMemo(() => inbox?.rows ?? [], [inbox?.rows]);
  const repositories = useMemo(() => [...new Set(allRows.map((row) => row.repo))], [allRows]);
  const repositoryRows = repository === ALL_REPOSITORIES ? allRows : allRows.filter((row) => row.repo === repository);
  const rows = repositoryRows.filter((row) => !unreadOnly || row.unread);
  const unread = repositoryRows.filter((row) => row.unread).length;
  const globalUnread = allRows.filter((row) => row.unread).length;
  const selectedRow = allRows.find((row) => String(row.id) === selectedId);
  const selectedKey = selectedRow ? notificationPrKey(selectedRow) : null;
  const selectedUrl = selectedRow ? safeExternalUrl(selectedRow.url) : undefined;
  const selectedAdded = Boolean(selectedRow?.added || (preview && selectedKey && preview.repo === selectedKey.repo && preview.number === selectedKey.number));
  const refreshing = pending.has('inbox-refresh') || Boolean(inbox?.loading) || loading;
  const initialLoading = (loading || Boolean(inbox?.loading)) && allRows.length === 0;

  useEffect(() => {
    setModeOverride(null);
  }, [inbox?.all]);

  useEffect(() => {
    if (repository !== ALL_REPOSITORIES && !repositories.includes(repository)) {
      setRepository(ALL_REPOSITORIES);
    }
  }, [repositories, repository]);

  useEffect(() => {
    if (!confirmingReadAll) return;
    const timer = setTimeout(() => setConfirmingReadAll(false), 3000);
    return () => clearTimeout(timer);
  }, [confirmingReadAll]);

  useEffect(() => {
    if (!globalUnread) setConfirmingReadAll(false);
  }, [globalUnread]);

  useEffect(() => {
    if (selectedId && !selectedRow) setSelectedId(null);
  }, [selectedId, selectedRow]);

  useEffect(() => {
    setActiveTab('conversation');
    setSelectedFile(null);
  }, [selectedId]);

  useEffect(() => {
    const request = ++previewRequest.current;
    let active = true;
    setSelectedFile(null);
    setPreviewError(null);

    if (!selectedRow || !selectedKey) {
      setPreview(null);
      setPreviewLoading(false);
      return () => {
        active = false;
      };
    }

    setPreview(null);
    setPreviewLoading(true);
    api.pr(selectedKey).then((detail) => {
      if (!active || request !== previewRequest.current) return;
      if (detail.repo !== selectedKey.repo || Number(detail.number) !== selectedKey.number) {
        setPreview(null);
        setPreviewError('The pull request changed while the notification preview was loading.');
        return;
      }
      setPreview(detail);
    }).catch((error: unknown) => {
      if (!active || request !== previewRequest.current) return;
      setPreviewError(errorMessage(error));
    }).finally(() => {
      if (active && request === previewRequest.current) setPreviewLoading(false);
    });

    return () => {
      active = false;
    };
  }, [previewRevision, selectedId, selectedRow?.added, selectedRow?.kind, selectedRow?.repo, selectedRow?.url]);

  useEffect(() => {
    if (!selectedId) return;
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || document.querySelector('.modal-backdrop')) return;
      event.preventDefault();
      setSelectedId(null);
    };
    window.addEventListener('keydown', closeOnEscape);
    return () => window.removeEventListener('keydown', closeOnEscape);
  }, [selectedId]);

  function selectMode(nextUnreadOnly: boolean) {
    if (nextUnreadOnly === unreadOnly) return;
    setModeOverride(nextUnreadOnly);
    onRefresh({ all: !nextUnreadOnly });
  }

  function selectRepository(nextRepository: string) {
    setRepository(nextRepository);
    if (selectedRow && nextRepository !== ALL_REPOSITORIES && selectedRow.repo !== nextRepository) {
      setSelectedId(null);
    }
  }

  function readAll() {
    if (!confirmingReadAll) {
      setConfirmingReadAll(true);
      return;
    }
    setConfirmingReadAll(false);
    onReadAll();
  }

  function openPreview(row: InboxRow) {
    setSelectedId(String(row.id));
    if (row.unread) onRead(row);
  }

  function closePreview() {
    setSelectedId(null);
  }

  return (
    <main className={`inbox-native ${selectedRow ? 'has-preview' : ''}`}>
      <section className="inbox-native__list-pane" aria-label="GitHub notifications">
        <div className="inbox-native__toolbar">
          <div className="inbox-native__modes" aria-label="Notification filter">
            <button className={!unreadOnly ? 'is-active' : ''} aria-pressed={!unreadOnly} onClick={() => selectMode(false)} disabled={pending.has('inbox-refresh')}>All <span>{repositoryRows.length}</span></button>
            <button className={unreadOnly ? 'is-active' : ''} aria-pressed={unreadOnly} onClick={() => selectMode(true)} disabled={pending.has('inbox-refresh')}>Unread <span>{unread}</span></button>
          </div>
          <select className="inbox-native__repo" aria-label="Filter by repository" value={repository} onChange={(event) => selectRepository(event.target.value)}>
            <option value={ALL_REPOSITORIES}>All repos</option>
            {repositories.map((repo) => <option key={repo} value={repo}>{repo}</option>)}
          </select>
          <button className={`inbox-native__button ${confirmingReadAll ? 'is-confirming' : ''}`} onClick={readAll} disabled={!globalUnread || pending.has('inbox-read-all')}>
            <CheckCheck size={14} /> {confirmingReadAll ? 'Confirm mark all read?' : 'Mark all read'}
          </button>
          <button className="inbox-native__icon-button" aria-label="Refresh notifications" title="Refresh" onClick={() => onRefresh({ all: !unreadOnly })} disabled={refreshing}>
            <RefreshCw size={14} className={refreshing ? 'spin' : ''} />
          </button>
          <span className="inbox-native__page">Page {inbox?.page ?? 1}</span>
        </div>

        <div className="inbox-native__table-scroll">
          {initialLoading ? (
            <div className="inbox-native__state" role="status"><RefreshCw className="spin" size={18} /><p>Loading notifications…</p></div>
          ) : rows.length === 0 ? (
            <div className="inbox-native__state">
              {unreadOnly ? <BellOff size={20} /> : <Inbox size={20} />}
              <strong>{repository !== ALL_REPOSITORIES ? `No notifications in ${repository}` : unreadOnly ? 'No unread notifications' : 'No notifications'}</strong>
              <p>{repository !== ALL_REPOSITORIES ? 'Try another repository or notification filter.' : unreadOnly ? 'Your GitHub inbox is caught up.' : 'Your GitHub inbox is empty.'}</p>
            </div>
          ) : (
            <table className="inbox-native__table" aria-label="Notifications">
              <colgroup><col className="col-unread" /><col className="col-repo" /><col /><col className="col-state" /><col className="col-kind" /><col className="col-reason" /><col className="col-time" /></colgroup>
              <thead><tr><th><span className="sr-only">Unread</span></th><th>Repo</th><th>Title</th><th>State</th><th>Type</th><th>Reason</th><th>Time</th></tr></thead>
              <tbody>
                {rows.map((row) => {
                  const isSelected = selectedId === String(row.id);
                  const isAdded = row.added || (isSelected && selectedAdded);
                  return (
                    <tr
                      key={String(row.id)}
                      className={`${row.unread ? 'is-unread' : ''} ${isSelected ? 'is-selected' : ''}`}
                      tabIndex={0}
                      aria-selected={isSelected}
                      onClick={() => openPreview(row)}
                      onKeyDown={(event) => {
                        if (event.target !== event.currentTarget) return;
                        if (event.key === 'Enter' || event.key === ' ') {
                          event.preventDefault();
                          openPreview(row);
                        }
                      }}
                    >
                      <td className="inbox-native__unread-cell">{row.unread && <span className="inbox-native__unread-dot" aria-label="Unread" />}</td>
                      <td className="inbox-native__repo-cell" title={row.repo}>{row.repo}</td>
                      <td className="inbox-native__title-cell" title={row.title}>{row.title}</td>
                      <td>{row.state && <span className={`inbox-native__state-label inbox-native__state-label--${row.state}`}>{row.state}</span>}</td>
                      <td className="inbox-native__kind-cell"><span>{kindLabels[row.kind] ?? row.kind}</span>{isAdded && <span className="inbox-native__added" title="Added to review queue" aria-label="Added to review queue">✓</span>}</td>
                      <td className="inbox-native__reason-cell" title={reasonLabels[row.reason] ?? row.reason}>{reasonLabels[row.reason] ?? row.reason}</td>
                      <td className="inbox-native__time-cell"><time title={row.updated_at}>{formatRelativeTime(row.updated_at)}</time></td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
          {inbox?.has_more && <div className="inbox-native__more"><button className="inbox-native__button" onClick={() => onRefresh({ more: true })} disabled={refreshing}>{refreshing ? 'Loading…' : 'Load more'}</button></div>}
        </div>
      </section>

      {selectedRow && <aside className="inbox-preview-native" aria-label={`Preview: ${selectedRow.title}`}>
        <header className="inbox-preview-native__header">
          <div className="inbox-preview-native__topline">
            <span>{kindLabels[selectedRow.kind] ?? selectedRow.kind}</span>
            <button className="inbox-native__icon-button" aria-label="Close notification preview" title="Close" onClick={closePreview}><X size={16} /></button>
          </div>
          <h2>{selectedRow.title}</h2>
          <div className="inbox-preview-native__meta">
            {selectedRow.state && <span className={`inbox-native__state-label inbox-native__state-label--${selectedRow.state}`}>{selectedRow.state}</span>}
            <span>{reasonLabels[selectedRow.reason] ?? selectedRow.reason}</span>
          </div>
          <div className="inbox-preview-native__actions">
            {selectedUrl && <a className="inbox-native__button" href={selectedUrl} target="_blank" rel="noreferrer"><ExternalLink size={14} /> Open on GitHub</a>}
            {selectedKey && !selectedAdded && <button className="inbox-native__button" onClick={() => onAddReview(selectedRow)} disabled={pending.has(`inbox-add-${selectedRow.id}`)}><ListPlus size={14} /> Add to review</button>}
            {selectedKey && selectedAdded && <span className="inbox-preview-native__added"><Check size={13} /> Added</span>}
            {selectedRow.unread && <button className="inbox-native__button" aria-label={`Mark ${selectedRow.title} as read`} onClick={() => onRead(selectedRow)} disabled={pending.has(`inbox-read-${selectedRow.id}`)}><Check size={14} /> Mark as read</button>}
          </div>
        </header>

        <div className="inbox-preview-native__tabs" role="tablist" aria-label="Notification preview">
          <button role="tab" aria-selected={activeTab === 'conversation'} className={activeTab === 'conversation' ? 'is-active' : ''} onClick={() => setActiveTab('conversation')}>Conversation{preview?.convo.length ? <span>{preview.convo.length}</span> : null}</button>
          <button role="tab" aria-selected={activeTab === 'files'} className={activeTab === 'files' ? 'is-active' : ''} onClick={() => setActiveTab('files')}>Files{preview?.files.length ? <span>{preview.files.length}</span> : null}</button>
        </div>

        <div className="inbox-preview-native__content" role="tabpanel" aria-label={activeTab === 'conversation' ? 'Conversation' : 'Files'} key={selectedId}>
          {previewError && <div className="inbox-native__inline-error" role="alert"><p>{previewError}</p>{selectedKey && <button className="inbox-native__button" onClick={() => setPreviewRevision((current) => current + 1)} disabled={previewLoading}><RefreshCw size={13} className={previewLoading ? 'spin' : ''} /> Try again</button>}</div>}
          {previewLoading && !preview ? (
            <div className="inbox-native__state" role="status"><RefreshCw className="spin" size={17} /><p>Loading preview…</p></div>
          ) : !selectedKey ? (
            <div className="inbox-native__state"><strong>Preview unavailable</strong><p>Open this notification on GitHub to inspect its content.</p></div>
          ) : preview ? (
            activeTab === 'conversation' ? (
              preview.convo.length ? <div className="inbox-preview-native__conversation">{preview.convo.map((item, index) => <article className="inbox-preview-native__comment" key={`${item.time}-${item.author}-${index}`}>
                <div className="inbox-preview-native__comment-meta">{item.author ? <Avatar name={item.author} size="sm" /> : <span className="inbox-preview-native__unknown-avatar">?</span>}<strong>{item.author || 'Unknown author'}</strong><time title={item.time}>{formatRelativeTime(item.time)}</time></div>
                <div className="inbox-preview-native__comment-text">{item.text || 'No text content.'}</div>
              </article>)}</div> : <div className="inbox-native__state"><p>Comments and activity will appear here.</p></div>
            ) : (
              <div className="inbox-preview-native__files">
                {preview.files.length ? <div className="inbox-preview-native__file-list">{preview.files.map((file, index) => <div key={`${file.path}-${index}`}>
                  <button className={`inbox-preview-native__file ${selectedFile === index ? 'is-active' : ''}`} aria-expanded={selectedFile === index} onClick={() => setSelectedFile(selectedFile === index ? null : index)} disabled={!preview.has_diff}>
                    <FileCode2 size={14} /><span title={file.path}>{file.path}</span><small className="diff-add">+{file.adds}</small><small className="diff-del">−{file.dels}</small><ChevronDown size={13} />
                  </button>
                  {selectedFile === index && <DiffViewer key={`${preview.repo}#${preview.number}:${preview.head_sha}:${index}`} pr={preview} headSha={preview.head_sha} file={file} fileIndex={index} />}
                </div>)}</div> : <div className="inbox-native__state"><p>No changed files.</p></div>}
                {!preview.has_diff && preview.files.length > 0 && <p className="inbox-preview-native__hint">Diff content is not available on the server.</p>}
              </div>
            )
          ) : !previewError ? <div className="inbox-native__state"><p>No preview content.</p></div> : null}
        </div>
      </aside>}
    </main>
  );
}
