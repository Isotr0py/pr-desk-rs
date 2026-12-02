import {
  ArrowUpRight,
  Check,
  ChevronDown,
  Clipboard,
  Clock3,
  GitPullRequest,
  Maximize2,
  Minimize2,
  Pin,
  Play,
  RefreshCw,
  X,
} from 'lucide-react';
import { lazy, Suspense, useEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import type { DetailTab, PrChanges, PrDetail, ReviewAnchor, ReviewComposerDraft, ReviewMessage, WorkbenchViewState } from '../types';
import { formatDateTime, formatRelativeTime, PRIORITIES, prId, priorityDescription, safeExternalUrl } from '../lib/utils';
import { api } from '../lib/api';
import { failedView, loadingView, readyView } from '../state/viewState';
import { reviewIsPending } from '../state/review';
import { AsyncSection, StateNotices } from './AsyncSection';
import { Avatar } from './Avatar';
import { ChecksPanel } from './ChecksPanel';
import { ConversationList } from './ConversationList';
import { FilesPanel } from './FilesPanel';
import { ImportanceOverview } from './ImportanceOverview';
import { ReviewActivity } from './ReviewActivity';
import { ReviewDiscussion } from './ReviewDiscussion';
import { ReviewReport } from './ReviewReport';
import { statusClass } from './PrTable';

const KimiTerminal = lazy(() => import('./KimiTerminal').then((module) => ({ default: module.KimiTerminal })));

interface DetailPanelProps {
  detail: PrDetail | null;
  loading: boolean;
  error: string | null;
  activeTab: DetailTab;
  kimiEnabled: boolean;
  language: string;
  theme: 'dark' | 'light';
  pending: Set<string>;
  reviewDraft: ReviewComposerDraft;
  reviewError: string | null;
  stale?: boolean;
  status: string;
  focused: boolean;
  onToggleFocus: () => void;
  onTab: (tab: DetailTab) => void;
  onClose: () => void;
  onPatch: (changes: PrChanges) => void;
  onRefresh: () => void;
  onReview: () => void;
  onReviewDraftChange: (draft: ReviewComposerDraft) => void;
  onReviewInteraction: (draft: ReviewComposerDraft) => Promise<boolean>;
  onRetryReviewInteraction: (message: ReviewMessage) => Promise<boolean>;
}

const tabs: Array<{ id: DetailTab; label: string }> = [
  { id: 'overview', label: 'Importance' },
  { id: 'review', label: 'Quality' },
  { id: 'conversation', label: 'Conversation' },
  { id: 'checks', label: 'Checks' },
  { id: 'files', label: 'Files' },
  { id: 'kimi', label: 'Kimi session' },
];

export function DetailPanel(props: DetailPanelProps) {
  const { detail, loading, error, activeTab, pending } = props;
  const [copied, setCopied] = useState<'link' | 'review' | null>(null);
  const [copyError, setCopyError] = useState<string | null>(null);
  const copyTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const copyRequest = useRef(0);
  const detailIdentity = useRef('');

  useEffect(() => {
    copyRequest.current += 1;
    setCopied(null);
    setCopyError(null);
    if (copyTimer.current) clearTimeout(copyTimer.current);
  }, [detail?.head_sha, detail?.number, detail?.repo, detail?.review.head_sha, detail?.review.reviewed_at]);

  useEffect(() => () => {
    if (copyTimer.current) clearTimeout(copyTimer.current);
  }, []);

  const emptyState: WorkbenchViewState = error
    ? failedView('detail', error, false)
    : loading ? loadingView(false) : readyView(false);
  const skeleton = <div className="detail-skeleton"><div className="skeleton-heading" /><div className="skeleton-tabs" />{Array.from({ length: 5 }, (_, index) => <div className="skeleton-content" key={index} />)}</div>;

  if (!detail) {
    return <aside className="detail-panel detail-panel--empty" tabIndex={-1}><AsyncSection state={emptyState} loading={skeleton} emptyTitle="Select a pull request" emptyHint="Choose a PR from the queue to see its review, conversation, checks, and files." emptyIcon={<GitPullRequest size={30} />} onRetry={props.onRefresh} /></aside>;
  }

  const id = prId(detail);
  const detailKey = { repo: detail.repo, number: detail.number };
  const reviewHead = detail.review.head_sha;
  detailIdentity.current = `${id}:${detail.head_sha}:${reviewHead}:${detail.review.reviewed_at}`;
  const reviewPending = pending.has(`review-${id}`);
  const refreshPending = pending.has(`refresh-${id}`);
  const reviewRunning = reviewPending || pending.has(`review-interaction-${id}`) || reviewIsPending(detail.review, detail.review_status);
  const reviewFailed = (detail.review.run?.status ?? detail.review_status) === 'failed';
  const url = safeExternalUrl(detail.url);
  const owner = detail.repo.split('/')[0] || detail.repo;
  const state = error
    ? failedView('detail', error, true)
    : loading ? loadingView(true) : {
      ...readyView(true),
      pending: Boolean(detail.view?.pending),
      stale: Boolean(props.stale || detail.view?.stale),
    };
  const sectionState = activeTab === 'overview' ? detail.sections?.importance.state
    : activeTab === 'review' ? detail.sections?.review.state
      : activeTab === 'conversation' ? detail.sections?.conversation.state
        : activeTab === 'checks' ? detail.sections?.checks.state
          : activeTab === 'files' ? detail.sections?.files.state : undefined;

  async function copyText(text: string, target: 'link' | 'review') {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      setCopyError(null);
      setCopied(target);
      if (copyTimer.current) clearTimeout(copyTimer.current);
      copyTimer.current = setTimeout(() => setCopied(null), 1800);
    } catch {
      setCopied(null);
      setCopyError('Clipboard access failed. Allow clipboard access and try again.');
    }
  }

  async function copyReview() {
    const request = ++copyRequest.current;
    const identity = detailIdentity.current;
    try {
      const result = await api.reviewMarkdown(detailKey);
      if (request !== copyRequest.current || identity !== detailIdentity.current) return;
      const identityMatches = result.repo === detailKey.repo
        && Number(result.number) === Number(detailKey.number)
        && Boolean(reviewHead)
        && result.head_sha === reviewHead;
      if (!identityMatches) {
        setCopyError('The review changed while it was being copied. Refresh and try again.');
        return;
      }
      await copyText(result.markdown, 'review');
    } catch {
      if (request === copyRequest.current && identity === detailIdentity.current) setCopyError('Couldn’t load the review Markdown. Refresh and try again.');
    }
  }

  function tabKeyboard(event: KeyboardEvent<HTMLElement>) {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
    event.preventDefault();
    const current = tabs.findIndex((tab) => tab.id === activeTab);
    const nextIndex = event.key === 'Home' ? 0 : event.key === 'End' ? tabs.length - 1 : event.key === 'ArrowRight' ? (current + 1) % tabs.length : (current - 1 + tabs.length) % tabs.length;
    const next = tabs[nextIndex]!;
    props.onTab(next.id);
    event.currentTarget.querySelector<HTMLButtonElement>(`[data-tab="${next.id}"]`)?.focus();
  }

  function anchorDiscussion(anchor: ReviewAnchor) {
    props.onReviewDraftChange({ ...props.reviewDraft, anchor, clientId: undefined });
    requestAnimationFrame(() => document.getElementById('review-discussion-input')?.focus());
  }

  return (
    <aside className="detail-panel" aria-label={`Details for ${detail.repo} #${detail.number}`} tabIndex={-1}>
      <div className="detail-header">
        <div className="detail-header__topline"><div className="detail-repo"><GitPullRequest size={15} /><Avatar name={owner} kind="org" size="sm" /><strong>{detail.repo}</strong>{url ? <a href={url} target="_blank" rel="noreferrer" className="detail-number">#{detail.number}</a> : <span>#{detail.number}</span>}<span className={`status-badge status-badge--${statusClass(detail.state)}`}>{detail.state || 'open'}</span>{props.stale && <span className="updating-label"><RefreshCw size={11} className="spin" /> Updating</span>}</div><div className="detail-header__window-actions"><button className="icon-button" title="Refresh this pull request" aria-label="Refresh this pull request" onClick={props.onRefresh} disabled={refreshPending}><RefreshCw size={16} className={refreshPending || loading ? 'spin' : ''} /></button><button className="icon-button detail-focus" title={props.focused ? 'Restore overlay view' : 'Expand details to full width'} aria-label={props.focused ? 'Restore overlay view' : 'Expand details to full width'} onClick={props.onToggleFocus}>{props.focused ? <Minimize2 size={16} /> : <Maximize2 size={16} />}</button><button className="icon-button detail-close" aria-label="Close pull request details" onClick={props.onClose}><X size={18} /></button></div></div>
        <h2>{detail.title}</h2>
        <div className="detail-byline"><span className="detail-author"><Avatar name={detail.author} size="sm" />{detail.author || 'Unknown author'}</span><span><Clock3 size={13} />Updated {formatRelativeTime(detail.updated_at || detail.updated)}</span><span className="head-sha" title={detail.head_sha}>@{detail.head_sha.slice(0, 8) || 'unknown'}</span></div>
        <div className="detail-actions">
          <div className="detail-actions__primary"><button className="button button--primary" onClick={props.onReview} disabled={reviewRunning}><Play size={15} />{reviewRunning ? 'Review running…' : reviewFailed ? 'Retry review' : detail.review.has ? 'Review again' : 'Run review'}</button>{url && <a className="button" href={url} target="_blank" rel="noreferrer">Open on GitHub <ArrowUpRight size={15} /></a>}{url && <button className="icon-button bordered" title="Copy GitHub URL" aria-label="Copy GitHub URL" onClick={() => void copyText(url, 'link')}>{copied === 'link' ? <Check size={16} /> : <Clipboard size={16} />}</button>}<button className="icon-button bordered" title="Copy review as Markdown" aria-label="Copy review as Markdown" disabled={!detail.review.has} onClick={() => void copyReview()}>{copied === 'review' ? <Check size={16} /> : <Clipboard size={16} />}</button></div>
          <div className="detail-actions__flags"><button className={`button button--small ${detail.pinned ? 'is-active' : ''}`} onClick={() => props.onPatch({ pinned: !detail.pinned })}><Pin size={14} />{detail.pinned ? 'Pinned' : 'Pin'}</button><label className={`board-toggle ${detail.on_board ? 'is-active' : ''}`}><input type="checkbox" checked={detail.on_board} onChange={(event) => props.onPatch({ on_board: event.target.checked })} /><span>{detail.on_board ? 'Remove from board' : 'Add to board'}</span></label></div>
        </div>
        {copyError && <p className="inline-error" role="alert">{copyError}</p>}
      </div>
      <div className="detail-properties">
        <label>Status<select value={['pending', 'reviewed', 'rejected'].includes(props.status) ? props.status : 'pending'} onChange={(event) => props.onPatch({ status: event.target.value as PrChanges['status'] })}><option value="pending">Pending</option><option value="reviewed">Reviewed</option><option value="rejected">Rejected</option></select><ChevronDown size={12} /></label>
        <label>Priority<select value={detail.priority} aria-label="Pull request priority" onChange={(event) => props.onPatch({ priority: Number(event.target.value) })}>{PRIORITIES.map((priority) => <option key={priority} value={priority}>{priorityDescription(priority)}</option>)}</select><ChevronDown size={12} /></label>
        <span className={`detail-ci ci-label--${statusClass(detail.ci)}`}><span className="status-dot" />{detail.ci || 'No CI status'}</span>
      </div>
      <nav className="detail-tabs" aria-label="Pull request details" role="tablist" onKeyDown={tabKeyboard}>
        {tabs.map((tab) => {
          const count = tab.id === 'conversation' ? detail.convo.length : tab.id === 'checks' ? detail.checks.length : tab.id === 'files' ? detail.files.length : tab.id === 'review' ? detail.review.comments.length : undefined;
          return <button key={tab.id} data-tab={tab.id} role="tab" className={activeTab === tab.id ? 'is-active' : ''} onClick={() => props.onTab(tab.id)} aria-selected={activeTab === tab.id} aria-controls={`detail-tab-${tab.id}`} tabIndex={activeTab === tab.id ? 0 : -1}><span>{tab.label}</span>{Boolean(count) && <span className="tab-count">{count}</span>}</button>;
        })}
      </nav>
      <div className="detail-content" role="tabpanel" id={`detail-tab-${activeTab}`} key={id}>
        <StateNotices state={state} onRetry={props.onRefresh} />
        {sectionState && sectionState.content !== 'empty' && <StateNotices state={sectionState} onRetry={props.onRefresh} />}
        {activeTab === 'overview' && <div className="tab-stack"><ImportanceOverview importance={detail.sections?.importance.data ?? detail.importance} language={props.language} /></div>}
        {activeTab === 'review' && (
          <div className="tab-stack review-workspace">
            <ReviewActivity run={detail.review.run} activity={detail.review.activity} status={detail.review_status} progress={detail.review_progress} startedAt={detail.review_started_at} pending={pending.has(`review-interaction-${id}`) || detail.review.discussion?.some((message) => message.status === 'queued' || message.status === 'running')} />
            {(!sectionState || sectionState.load !== 'error' || detail.review.has) && <ReviewReport review={detail.review} currentHead={detail.head_sha} language={props.language} running={reviewRunning} onAnchor={anchorDiscussion} />}
            <ReviewDiscussion
              review={detail.review}
              draft={props.reviewDraft}
              pending={pending.has(`review-interaction-${id}`)}
              running={reviewRunning}
              error={props.reviewError}
              onDraftChange={props.onReviewDraftChange}
              onSubmit={props.onReviewInteraction}
              onRetry={props.onRetryReviewInteraction}
              onRun={props.onReview}
            />
          </div>
        )}
        {activeTab === 'conversation' && <ConversationList items={detail.sections?.conversation.data ?? detail.convo} state={detail.sections?.conversation.state} onRetry={props.onRefresh} />}
        {activeTab === 'checks' && <ChecksPanel checks={detail.sections?.checks.data ?? detail.checks} state={detail.sections?.checks.state} onRetry={props.onRefresh} />}
        {activeTab === 'files' && <FilesPanel detail={detail} state={detail.sections?.files.state} onRefresh={props.onRefresh} />}
        {activeTab === 'kimi' && <Suspense fallback={<div className="centered-state"><RefreshCw className="spin" size={22} /><p>Loading terminal…</p></div>}><KimiTerminal pr={detail} enabled={props.kimiEnabled} theme={props.theme} /></Suspense>}
      </div>
      <footer className="detail-footer"><span>Head <code>{detail.head_sha || 'unknown'}</code></span><span>Updated {formatDateTime(detail.updated_at || detail.updated)}</span></footer>
    </aside>
  );
}
