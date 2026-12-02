import { ArrowUpRight, ListPlus, RefreshCw, X } from 'lucide-react';
import { useEffect, useState } from 'react';
import type { InboxRow, NotificationPreview, PreviewTab } from '../types';
import { notificationPreviewKey, notificationPrKey, safeExternalUrl } from '../lib/utils';
import { failedView, loadingView, readyView } from '../state/viewState';
import { AsyncSection, StateNotices } from './AsyncSection';
import { ConversationList } from './ConversationList';
import { NotificationFilesPanel } from './NotificationFilesPanel';
import { statusClass } from './PrTable';

interface InboxPreviewProps {
  row: InboxRow;
  preview: NotificationPreview | null;
  loading: boolean;
  error: string | null;
  pending: Set<string>;
  onClose: () => void;
  onRefresh: () => void;
  onAddReview: (row: InboxRow) => void;
}

export function InboxPreview({ row, preview, loading, error, pending, onClose, onRefresh, onAddReview }: InboxPreviewProps) {
  const [tab, setTab] = useState<PreviewTab>('conversation');
  useEffect(() => setTab('conversation'), [row.id]);
  const url = safeExternalUrl(preview?.url || row.url);
  const key = notificationPreviewKey(row);
  const prKey = notificationPrKey(row);
  const added = preview?.added ?? row.added;
  const hasContent = Boolean(preview?.conversation.data || preview?.files.data || preview?.diff.data);
  const state = error
    ? failedView('notification', error, hasContent)
    : preview?.view ?? (loading ? loadingView(hasContent) : readyView(hasContent));
  const refreshing = loading || state.pending;

  return (
    <aside className="inbox-preview" aria-label={`Notification ${preview?.title || row.title}`}>
      <header className="inbox-preview__header">
        <div className="inbox-preview__topline"><span className="eyebrow">{preview?.kind || row.kind} · {row.reason}</span><div><button className="icon-button" aria-label="Refresh notification preview" onClick={onRefresh} disabled={refreshing}><RefreshCw size={15} className={refreshing ? 'spin' : ''} /></button><button className="icon-button" aria-label="Close notification preview" onClick={onClose}><X size={17} /></button></div></div>
        <h2>{preview?.title || row.title}</h2>
        <div className="inbox-preview__meta"><strong>{preview?.repo || row.repo}</strong><span className={`status-badge status-badge--${statusClass(preview?.state || row.state)}`}>{preview?.state || row.state || 'Unknown'}</span></div>
        <div className="detail-actions__primary">{url && <a className="button" href={url} target="_blank" rel="noreferrer">Open on GitHub <ArrowUpRight size={15} /></a>}{prKey && !added && <button className="button button--primary" onClick={() => onAddReview(row)} disabled={pending.has(`inbox-add-${row.id}`)}><ListPlus size={15} /> Add to queue</button>}{prKey && added && <span className="quiet-success">In review queue</span>}</div>
      </header>
      <nav className="detail-tabs" aria-label="Notification preview" role="tablist">
        <button role="tab" className={tab === 'conversation' ? 'is-active' : ''} aria-selected={tab === 'conversation'} onClick={() => setTab('conversation')}>Conversation{preview?.conversation.data?.length ? <span className="tab-count">{preview.conversation.data.length}</span> : null}</button>
        <button role="tab" className={tab === 'files' ? 'is-active' : ''} aria-selected={tab === 'files'} onClick={() => setTab('files')}>Files{(preview?.diff.data?.length || preview?.files.data?.length) ? <span className="tab-count">{preview?.diff.data?.length || preview?.files.data?.length}</span> : null}</button>
      </nav>
      <div className="detail-content" key={preview?.thread_id ?? row.id}>
        {tab === 'conversation' && (preview?.conversation.data ? <><StateNotices state={preview.conversation.state} onRetry={onRefresh} /><ConversationList items={preview.conversation.data} /></> : key ? <AsyncSection state={preview?.conversation.state ?? state} emptyTitle="No conversation entries" emptyHint="Comments and activity will appear here." onRetry={onRefresh} /> : <div className="empty-state empty-state--tab"><h3>Preview unavailable</h3><p>Open this notification on GitHub to inspect its content.</p></div>)}
        {tab === 'files' && (preview ? <NotificationFilesPanel key={preview.thread_id} files={preview.files.data ?? []} diff={preview.diff.data ?? []} filesState={preview.files.state} diffState={preview.diff.state} onRetry={onRefresh} /> : key ? <AsyncSection state={state} emptyTitle="No changed files" emptyHint="File information is not available for this notification." onRetry={onRefresh} /> : <div className="empty-state empty-state--tab"><h3>Preview unavailable</h3><p>Open this notification on GitHub to inspect its content.</p></div>)}
      </div>
    </aside>
  );
}
