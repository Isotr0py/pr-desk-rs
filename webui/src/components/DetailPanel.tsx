import {
  AlertTriangle,
  ArrowUpRight,
  Check,
  CheckCircle2,
  ChevronDown,
  Clipboard,
  Clock3,
  ExternalLink,
  FileCode2,
  Files,
  GitPullRequest,
  ListChecks,
  MessageSquareText,
  Pin,
  Play,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  SquareTerminal,
  UserRound,
  X,
  XCircle,
} from 'lucide-react';
import { lazy, Suspense, useEffect, useState } from 'react';
import type { CheckRun, DetailTab, PrChanges, PrDetail, ReviewComment } from '../types';
import { formatDateTime, formatMetric, formatRelativeTime, PRIORITIES, prId, safeExternalUrl, scoreTone } from '../lib/utils';
import { DiffViewer } from './DiffViewer';

const KimiTerminal = lazy(() => import('./KimiTerminal').then((module) => ({ default: module.KimiTerminal })));

interface DetailPanelProps {
  detail: PrDetail | null;
  loading: boolean;
  error: string | null;
  activeTab: DetailTab;
  kimiEnabled: boolean;
  theme: 'dark' | 'light';
  pending: Set<string>;
  stale?: boolean;
  status: string;
  onTab: (tab: DetailTab) => void;
  onClose: () => void;
  onPatch: (changes: PrChanges) => void;
  onRefresh: () => void;
  onReview: () => void;
}

const tabs: Array<{ id: DetailTab; label: string; icon: typeof GitPullRequest }> = [
  { id: 'overview', label: 'Overview', icon: Sparkles },
  { id: 'review', label: 'Review', icon: ShieldCheck },
  { id: 'conversation', label: 'Conversation', icon: MessageSquareText },
  { id: 'checks', label: 'Checks', icon: ListChecks },
  { id: 'files', label: 'Files', icon: Files },
  { id: 'kimi', label: 'Kimi', icon: SquareTerminal },
];

function unknownText(value: unknown, fallback = '—'): string {
  return typeof value === 'string' || typeof value === 'number' ? String(value) : fallback;
}

function SeverityIcon({ severity }: { severity: string }) {
  const normalized = severity.toLowerCase();
  if (['high', 'critical', 'error'].includes(normalized)) return <XCircle size={16} />;
  if (['medium', 'warning', 'warn'].includes(normalized)) return <AlertTriangle size={16} />;
  return <CheckCircle2 size={16} />;
}

function ReviewCommentCard({ comment }: { comment: ReviewComment }) {
  return (
    <article className={`review-comment review-comment--${comment.severity.toLowerCase()}`}>
      <div className="review-comment__header"><SeverityIcon severity={comment.severity} /><strong>{comment.severity}</strong><span>{comment.category}</span></div>
      {comment.location && <code className="review-comment__location">{comment.location}</code>}
      <p className="prewrapped">{comment.content}</p>
    </article>
  );
}

export function DetailPanel(props: DetailPanelProps) {
  const { detail, loading, error, activeTab, pending } = props;
  const [copied, setCopied] = useState(false);
  const [selectedFile, setSelectedFile] = useState<number | null>(null);

  useEffect(() => {
    setSelectedFile(null);
    setCopied(false);
  }, [detail?.head_sha, detail?.number, detail?.repo]);

  if (!detail) {
    return <aside className="detail-panel detail-panel--empty">{loading ? <div className="detail-skeleton"><div className="skeleton-heading" /><div className="skeleton-tabs" />{Array.from({ length: 5 }, (_, index) => <div className="skeleton-content" key={index} />)}</div> : error ? <div className="empty-state"><XCircle size={28} /><h3>Couldn’t load this PR</h3><p>{error}</p><button className="button" onClick={props.onRefresh}><RefreshCw size={15} /> Try again</button></div> : <div className="empty-state empty-state--detail"><span className="empty-state__icon"><GitPullRequest size={30} /></span><h3>Select a pull request</h3><p>Choose a PR from the queue to see its review, conversation, checks, and files.</p><span className="keyboard-hint"><kbd>↵</kbd> Open selected PR</span></div>}</aside>;
  }

  const id = prId(detail);
  const reviewPending = pending.has(`review-${id}`);
  const refreshPending = pending.has(`refresh-${id}`);
  const url = safeExternalUrl(detail.url);
  const score = detail.importance?.score ?? 0;

  async function copyLink() {
    if (!url) return;
    try {
      await navigator.clipboard.writeText(url);
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    } catch {
      setCopied(false);
    }
  }

  return (
    <aside className="detail-panel" aria-label={`Details for ${detail.repo} #${detail.number}`}>
      <div className="detail-header">
        <div className="detail-header__topline"><div className="detail-repo"><GitPullRequest size={15} /><strong>{detail.repo}</strong><span>#{detail.number}</span><span className={`status-badge status-badge--${detail.state === 'open' ? 'good' : 'neutral'}`}>{detail.state}</span>{props.stale && <span className="updating-label"><RefreshCw size={11} className="spin" /> Updating</span>}</div><div className="detail-header__window-actions"><button className="icon-button" title="Refresh this pull request" aria-label="Refresh this pull request" onClick={props.onRefresh} disabled={refreshPending}><RefreshCw size={16} className={refreshPending || loading ? 'spin' : ''} /></button><button className="icon-button detail-close" aria-label="Close pull request details" onClick={props.onClose}><X size={18} /></button></div></div>
        <h2>{detail.title}</h2>
        <div className="detail-byline"><span><UserRound size={13} />{detail.author}</span><span><Clock3 size={13} />Updated {formatRelativeTime(detail.updated_at || detail.updated)}</span><span className="head-sha" title={detail.head_sha}>@{detail.head_sha?.slice(0, 8) || 'unknown'}</span></div>
        <div className="detail-actions">
          <div className="detail-actions__primary"><button className="button button--primary" onClick={props.onReview} disabled={reviewPending}><Play size={15} />{reviewPending ? 'Queuing…' : detail.review?.has ? 'Review again' : 'Run review'}</button>{url && <a className="button" href={url} target="_blank" rel="noreferrer">Open on GitHub <ArrowUpRight size={15} /></a>}{url && <button className="icon-button bordered" title="Copy GitHub URL" aria-label="Copy GitHub URL" onClick={() => void copyLink()}>{copied ? <Check size={16} /> : <Clipboard size={16} />}</button>}</div>
          <div className="detail-actions__flags"><button className={`button button--small ${detail.pinned ? 'is-active' : ''}`} onClick={() => props.onPatch({ pinned: !detail.pinned })}><Pin size={14} />{detail.pinned ? 'Pinned' : 'Pin'}</button><label className={`board-toggle ${detail.on_board ? 'is-active' : ''}`}><input type="checkbox" checked={detail.on_board} onChange={(event) => props.onPatch({ on_board: event.target.checked })} /><span>Review board</span></label></div>
        </div>
      </div>
      <div className="detail-properties">
        <label>Status<select value={['pending', 'reviewed', 'rejected'].includes(props.status) ? props.status : 'pending'} onChange={(event) => props.onPatch({ status: event.target.value as PrChanges['status'] })}><option value="pending">Pending</option><option value="reviewed">Reviewed</option><option value="rejected">Rejected</option></select><ChevronDown size={12} /></label>
        <label>Priority<select value={detail.priority} onChange={(event) => props.onPatch({ priority: Number(event.target.value) })}>{PRIORITIES.map((priority) => <option key={priority} value={priority}>P{priority}</option>)}</select><ChevronDown size={12} /></label>
        <span className="detail-ci"><span className="status-dot" />{detail.ci || 'No CI status'}</span>
      </div>
      <nav className="detail-tabs" aria-label="Pull request details">
        {tabs.map((tab) => {
          const Icon = tab.icon;
          const count = tab.id === 'conversation' ? detail.convo?.length : tab.id === 'checks' ? detail.checks?.length : tab.id === 'files' ? detail.files?.length : tab.id === 'review' ? detail.review?.comments?.length : undefined;
          return <button key={tab.id} className={activeTab === tab.id ? 'is-active' : ''} onClick={() => props.onTab(tab.id)} aria-current={activeTab === tab.id ? 'page' : undefined}><Icon size={15} /><span>{tab.label}</span>{Boolean(count) && <span className="tab-count">{count}</span>}</button>;
        })}
      </nav>
      <div className="detail-content">
        {error && <div className="inline-error" role="alert">{error}</div>}
        {activeTab === 'overview' && (
          <div className="tab-stack">
            <section className="score-hero">
              <div className={`score-ring score-ring--${scoreTone(score)}`} style={{ '--score': `${Math.max(0, Math.min(10, score)) * 36}deg` } as React.CSSProperties}><div><strong>{formatMetric(score)}</strong><span>Importance score</span></div></div>
              <div className="score-hero__copy"><span className="eyebrow">Review importance</span><h3>{score >= 8 ? 'Worth your attention now' : score >= 5 ? 'A solid review candidate' : 'Review when the queue slows down'}</h3><p>Calculated from repository context, change size, review state, and activity. This is distinct from review quality.</p><span className="method-label">{detail.importance?.method || 'Rules-based scoring'} · {detail.importance?.version || 'current'}</span></div>
            </section>
            <section className="detail-section"><div className="section-heading"><h3>Why this score</h3><span>{detail.importance?.factors?.length ?? 0} factors</span></div><div className="factor-list">{detail.importance?.factors?.length ? detail.importance.factors.map((factor, index) => <div className="factor" key={`${factor.label_key || factor.label}-${index}`}><div className="factor__top"><strong>{factor.label || factor.label_key}</strong><span>{factor.points > 0 ? '+' : ''}{factor.points}{factor.max_points ? ` / ${factor.max_points}` : ''}</span></div><div className="factor__bar"><span style={{ width: `${Math.min(100, Math.max(2, Math.abs(factor.points) / Math.max(1, factor.max_points || 100) * 100))}%` }} /></div>{(factor.evidence || factor.rule_evidence) && <p>{factor.evidence || factor.rule_evidence}</p>}<small>{factor.group}</small></div>) : <p className="muted">No scoring factors have been recorded for this pull request.</p>}</div></section>
            {detail.review?.has && <section className="detail-section"><div className="section-heading"><h3>Latest review</h3><button className="text-button" onClick={() => props.onTab('review')}>Open review <ArrowUpRight size={13} /></button></div><p className="review-summary prewrapped">{detail.review.summary || 'Review completed without a summary.'}</p></section>}
          </div>
        )}
        {activeTab === 'review' && (
          <div className="tab-stack">
            {(detail.review_status || detail.review_progress) && <div className={`review-progress ${detail.review_status === 'failed' ? 'review-progress--error' : ''}`}><RefreshCw size={16} className={detail.review_status === 'running' ? 'spin' : ''} /><div><strong>{detail.review_status || 'Review status'}</strong><p>{detail.review_progress}</p></div></div>}
            {!detail.review?.has ? <div className="empty-state empty-state--tab"><span className="empty-state__icon"><ShieldCheck size={28} /></span><h3>No review yet</h3><p>Run a review to get a structured assessment, risk flags, and actionable comments for this head commit.</p><button className="button button--primary" onClick={props.onReview} disabled={reviewPending}><Play size={15} /> Start review</button></div> : <>
              <section className="review-overview"><div className={`review-score review-score--${scoreTone(detail.review.score)}`}><strong>{formatMetric(detail.review.score)}</strong><span>Quality score</span></div><div><span className="eyebrow">Head {detail.review.head_sha?.slice(0, 8) || 'unknown'}</span><h3>{detail.review.size_line || 'Structured code review'}</h3><p>Reviewed {formatDateTime(detail.review.reviewed_at)} · {detail.review.scoring_version || 'standard scoring'}</p></div></section>
              {detail.review.flagged?.length > 0 && <section className="flagged"><AlertTriangle size={17} /><div><strong>Review flags</strong><ul>{detail.review.flagged.map((flag, index) => <li key={`${flag}-${index}`}>{flag}</li>)}</ul></div></section>}
              <section className="detail-section"><div className="section-heading"><h3>Summary</h3></div><p className="review-summary prewrapped">{detail.review.summary || 'No summary was provided.'}</p></section>
              {detail.review.dimensions?.length > 0 && <section className="detail-section"><div className="section-heading"><h3>Dimensions</h3></div><div className="dimension-grid">{detail.review.dimensions.map((dimension, index) => { const label = Array.isArray(dimension) ? dimension[0] : dimension.label; const value = Array.isArray(dimension) ? dimension[1] : dimension.score; return <div className="dimension" key={`${label}-${index}`}><span>{label}</span><strong>{value}</strong><div><span style={{ width: `${Math.max(0, Math.min(100, value))}%` }} /></div></div>; })}</div></section>}
              <section className="detail-section"><div className="section-heading"><h3>Review comments</h3><span>{detail.review.comments?.length ?? 0}</span></div>{detail.review.comments?.length ? <div className="review-comments">{detail.review.comments.map((comment, index) => <ReviewCommentCard comment={comment} key={`${comment.location}-${index}`} />)}</div> : <div className="quiet-success"><CheckCircle2 size={18} />No actionable comments were generated.</div>}</section>
            </>}
          </div>
        )}
        {activeTab === 'conversation' && <section className="detail-section conversation"><div className="section-heading"><h3>Conversation</h3><span>{detail.convo?.length ?? 0} entries</span></div>{detail.convo?.length ? detail.convo.map((item, index) => <article className="conversation-item" key={`${item.time}-${item.author}-${index}`}><div className="conversation-avatar" aria-hidden="true">{item.author?.slice(0, 2).toUpperCase() || '??'}</div><div className="conversation-item__body"><div><strong>{item.author || 'Unknown author'}</strong><span className="kind-badge">{item.kind}</span><time title={item.time}>{formatRelativeTime(item.time)}</time></div><div className="markdown-text prewrapped">{item.text || 'No text content.'}</div></div></article>) : <div className="empty-state empty-state--tab"><MessageSquareText size={28} /><h3>No conversation entries</h3><p>Comments and review discussion will appear here.</p></div>}</section>}
        {activeTab === 'checks' && <section className="detail-section"><div className="section-heading"><h3>Checks</h3><span>{detail.checks?.length ?? 0} runs</span></div>{detail.checks?.length ? <div className="checks-list">{detail.checks.map((check: CheckRun, index) => { const name = unknownText(check.name ?? check.title, `Check ${index + 1}`); const conclusion = unknownText(check.conclusion ?? check.state ?? check.status, 'Unknown'); const checkUrl = safeExternalUrl(typeof check.details_url === 'string' ? check.details_url : typeof check.url === 'string' ? check.url : undefined); return <article className="check-row" key={`${name}-${index}`}><span className={`check-row__icon check-row__icon--${conclusion.toLowerCase()}`}>{['success', 'passed', 'neutral'].includes(conclusion.toLowerCase()) ? <CheckCircle2 size={18} /> : ['failure', 'failed', 'error', 'timed_out'].includes(conclusion.toLowerCase()) ? <XCircle size={18} /> : <Clock3 size={18} />}</span><div><strong>{name}</strong><span>{unknownText(check.status)} · {conclusion}</span></div>{checkUrl && <a className="icon-button" href={checkUrl} target="_blank" rel="noreferrer" aria-label={`Open ${name} on GitHub`}><ExternalLink size={15} /></a>}</article>; })}</div> : <div className="empty-state empty-state--tab"><ListChecks size={28} /><h3>No checks reported</h3><p>This pull request does not have any check runs yet.</p></div>}</section>}
        {activeTab === 'files' && <section className="detail-section files-section"><div className="section-heading"><h3>Changed files</h3><span>{detail.files?.length ?? 0} files</span></div>{detail.files?.length ? <><div className="files-list">{detail.files.map((file, index) => <button className={`file-row ${selectedFile === index ? 'is-active' : ''}`} key={`${file.path}-${index}`} onClick={() => setSelectedFile(selectedFile === index ? null : index)} disabled={!detail.has_diff}><FileCode2 size={15} /><span>{file.path}</span><small className="diff-add">+{file.adds}</small><small className="diff-del">−{file.dels}</small><ChevronDown size={14} /></button>)}</div>{selectedFile !== null && detail.files[selectedFile] && <DiffViewer key={`${id}:${detail.head_sha}:${selectedFile}`} pr={detail} headSha={detail.head_sha} file={detail.files[selectedFile]} fileIndex={selectedFile} />}</> : <div className="empty-state empty-state--tab"><Files size={28} /><h3>No changed files</h3><p>File information is not available for this pull request.</p></div>}{!detail.has_diff && <p className="field-help">Diff content is not available on the server.</p>}</section>}
        {activeTab === 'kimi' && <Suspense fallback={<div className="centered-state"><RefreshCw className="spin" size={22} /><p>Loading terminal…</p></div>}><KimiTerminal pr={detail} enabled={props.kimiEnabled} theme={props.theme} /></Suspense>}
      </div>
      <footer className="detail-footer"><span>Head <code>{detail.head_sha || 'unknown'}</code></span><span>Updated {formatDateTime(detail.updated_at || detail.updated)}</span></footer>
    </aside>
  );
}
