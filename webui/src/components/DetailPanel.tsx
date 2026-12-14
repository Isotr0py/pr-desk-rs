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
  X,
  XCircle,
} from 'lucide-react';
import { lazy, Suspense, useEffect, useRef, useState } from 'react';
import type { CheckRun, DetailTab, PrChanges, PrDetail, ReviewComment } from '../types';
import { formatDateTime, formatMetric, formatRelativeTime, prId, safeExternalUrl, scoreTone } from '../lib/utils';
import { Avatar } from './Avatar';
import { DiffViewer } from './DiffViewer';
import { ImportanceOverview } from './ImportanceOverview';
import { QualityDimensions } from './QualityDimensions';
import './detail.css';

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
  stale?: boolean;
  status: string;
  focused: boolean;
  onToggleFocus: () => void;
  onTab: (tab: DetailTab) => void;
  onClose: () => void;
  onPatch: (changes: PrChanges) => void;
  onRefresh: () => void;
  onReview: () => void;
}

const tabs: Array<{ id: DetailTab; label: string }> = [
  { id: 'overview', label: 'Importance' },
  { id: 'review', label: 'Quality' },
  { id: 'conversation', label: 'Conversation' },
  { id: 'checks', label: 'Checks' },
  { id: 'files', label: 'Files' },
  { id: 'kimi', label: 'Kimi session' },
];

function unknownText(value: unknown, fallback = '—'): string {
  return typeof value === 'string' || typeof value === 'number' ? String(value) : fallback;
}

function SeverityIcon({ severity }: { severity: string }) {
  const normalized = severity.toLowerCase();
  if (['high', 'critical', 'error'].includes(normalized)) return <XCircle size={14} />;
  if (['medium', 'warning', 'warn'].includes(normalized)) return <AlertTriangle size={14} />;
  return <CheckCircle2 size={14} />;
}

function ReviewLog({ lines }: { lines: string[] }) {
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const element = ref.current;
    if (element) element.scrollTop = element.scrollHeight;
  }, [lines]);

  return (
    <div ref={ref} className="review-log" role="log" aria-label="Review live output">
      {lines.map((line, index) => <div key={`${index}:${line}`}>{line}</div>)}
    </div>
  );
}

function ReviewCommentCard({ comment }: { comment: ReviewComment }) {
  return (
    <article className={`review-comment review-comment--${comment.severity.toLowerCase()}`}>
      <div className="review-comment__header">
        <SeverityIcon severity={comment.severity} />
        <strong>{comment.severity}</strong>
        {comment.category && <span>{comment.category}</span>}
      </div>
      {comment.location && <code className="review-comment__location">{comment.location}</code>}
      <p className="prewrapped">{comment.content}</p>
    </article>
  );
}

export function buildReviewMarkdown(detail: PrDetail): string {
  const review = detail.review;
  const sections = [`## Review: ${detail.repo}#${detail.number}`];
  if (Number.isFinite(review.score)) {
    sections.push(`**Score: ${review.score.toFixed(1)}/10**${review.size_line ? ` · ${review.size_line}` : ''}`);
  }
  if (review.dimensions?.length) {
    sections.push(review.dimensions.map((dimension) => {
      const label = Array.isArray(dimension) ? dimension[0] : dimension.label;
      const score = Array.isArray(dimension) ? dimension[1] : dimension.score;
      return `- ${label}: ${score}`;
    }).join('\n'));
  }
  if (review.summary) sections.push(`### Summary\n\n${review.summary}`);
  if (review.flagged?.length) {
    sections.push(`### Flagged files\n\n${review.flagged.map((flag) => {
      const separator = flag.indexOf(' — ');
      if (separator < 0) return `- \`${flag}\``;
      return `- \`${flag.slice(0, separator)}\` — ${flag.slice(separator + 3)}`;
    }).join('\n')}`);
  }
  if (review.comments?.length) {
    sections.push(`### Line comments\n\n${review.comments.map((comment) => (
      `- **[${comment.severity || 'other'}]** \`${comment.location}\`: ${comment.content}`
    )).join('\n')}`);
  }
  return `${sections.join('\n\n').trimEnd()}\n`;
}

function checkState(check: CheckRun): { conclusion: string; label: string; tone: 'success' | 'failure' | 'pending' } {
  const status = unknownText(check.status, '').toLowerCase();
  const conclusion = unknownText(check.conclusion ?? check.state, status || 'unknown').toLowerCase();
  if (['success', 'passed', 'neutral'].includes(conclusion)) return { conclusion, label: 'Passed', tone: 'success' };
  if (['failure', 'failed', 'error', 'timed_out', 'cancelled', 'action_required'].includes(conclusion)) {
    return { conclusion, label: 'Failed', tone: 'failure' };
  }
  return { conclusion, label: 'Running', tone: 'pending' };
}

export function DetailPanel(props: DetailPanelProps) {
  const { detail, loading, error, activeTab, pending } = props;
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const [selectedFile, setSelectedFile] = useState<number | null>(null);

  useEffect(() => {
    setSelectedFile(null);
    setCopyState('idle');
  }, [detail?.head_sha, detail?.number, detail?.repo]);

  if (!detail) {
    return (
      <aside className="detail-panel detail-panel--compact detail-panel--empty">
        {loading ? (
          <div className="detail-skeleton">
            <div className="skeleton-heading" />
            <div className="skeleton-tabs" />
            {Array.from({ length: 5 }, (_, index) => <div className="skeleton-content" key={index} />)}
          </div>
        ) : error ? (
          <div className="empty-state">
            <XCircle size={28} />
            <h3>Couldn’t load this PR</h3>
            <p>{error}</p>
            <button className="button" onClick={props.onRefresh}><RefreshCw size={15} /> Try again</button>
          </div>
        ) : (
          <div className="empty-state empty-state--detail">
            <span className="empty-state__icon"><GitPullRequest size={30} /></span>
            <h3>Select a pull request</h3>
            <p>Choose a PR from the queue to see its review, conversation, checks, and files.</p>
            <span className="keyboard-hint"><kbd>↵</kbd> Open selected PR</span>
          </div>
        )}
      </aside>
    );
  }

  const id = prId(detail);
  const reviewPending = pending.has(`review-${id}`);
  const refreshPending = pending.has(`refresh-${id}`);
  const reviewRunning = reviewPending || ['queued', 'running'].includes(detail.review_status);
  const url = safeExternalUrl(detail.url)
    ?? safeExternalUrl(`https://github.com/${detail.repo}/pull/${detail.number}`);
  const ciLabel = detail.ci === 'success' ? 'CI passed'
    : detail.ci === 'failure' ? 'CI failed'
      : detail.ci === 'pending' ? 'CI pending' : detail.ci;

  async function copyReport() {
    if (!detail?.review?.has) return;
    try {
      await navigator.clipboard.writeText(buildReviewMarkdown(detail));
      setCopyState('copied');
    } catch {
      setCopyState('failed');
    }
    setTimeout(() => setCopyState('idle'), 1800);
  }

  return (
    <aside className="detail-panel detail-panel--compact" aria-label={`Details for ${detail.repo} #${detail.number}`}>
      <header className="detail-header">
        <div className="detail-header__topline">
          <div className="detail-header__window-actions">
            <button className="icon-button" title="Refresh this pull request" aria-label="Refresh this pull request" onClick={props.onRefresh} disabled={refreshPending}>
              <RefreshCw size={14} className={refreshPending || loading ? 'spin' : ''} />
            </button>
            <button className="icon-button detail-close" aria-label="Close pull request details" onClick={props.onClose}><X size={16} /></button>
          </div>
        </div>
        <h2>{detail.title}</h2>
        <div className="detail-byline">
          {detail.author && <span className="detail-author"><Avatar name={detail.author} size="sm" />{detail.author}</span>}
          <span className="detail-repo">{detail.repo}</span>
          {url ? <a className="detail-number" href={url} target="_blank" rel="noreferrer">#{detail.number}</a> : <span>#{detail.number}</span>}
          <span className="detail-updated">{formatRelativeTime(detail.updated_at || detail.updated)}</span>
          {props.stale && <span className="updating-label"><RefreshCw size={11} className="spin" /> Updating</span>}
        </div>
        <div className="detail-statuses">
          <span className={`detail-state detail-state--${detail.state}`}>{detail.state || 'open'}</span>
          {ciLabel && <span className={`detail-ci detail-ci--${detail.ci}`}><span className="status-dot" />{ciLabel}</span>}
          {url && <a className="detail-github-link" href={url} target="_blank" rel="noreferrer">GitHub <ArrowUpRight size={12} /></a>}
        </div>
        <div className="detail-actions" aria-label="Pull request actions">
          <button className={`button button--small ${detail.pinned ? 'is-active' : ''}`} aria-pressed={detail.pinned} onClick={() => props.onPatch({ pinned: !detail.pinned })}>
            <Pin size={13} />{detail.pinned ? 'Pinned' : 'Pin'}
          </button>
          <button className={`button button--small ${detail.on_board ? 'is-active' : ''}`} aria-pressed={detail.on_board} onClick={() => props.onPatch({ on_board: !detail.on_board })}>
            {detail.on_board ? 'Remove from board' : 'Add to board'}
          </button>
          <label className="detail-priority" title="Priority">
            <span className="sr-only">Priority</span>
            <select aria-label="Priority" value={detail.priority} onChange={(event) => props.onPatch({ priority: Number(event.target.value) })}>
              <option value={0}>—</option>
              <option value={1}>P0</option>
              <option value={2}>P1</option>
              <option value={3}>P2</option>
            </select>
            <ChevronDown size={11} />
          </label>
          <button className="button button--small" onClick={props.onReview} disabled={reviewRunning} title={detail.review_status === 'failed' ? detail.review_progress : 'Run pre-review'}>
            {reviewRunning ? <RefreshCw size={13} className="spin" /> : <Play size={13} />}
            {reviewRunning ? 'Review running…' : detail.review_status === 'failed' ? 'Retry review' : 'Start pre-review'}
          </button>
          <button className="icon-button bordered detail-copy" title="Copy review as Markdown" aria-label="Copy review as Markdown" onClick={() => void copyReport()} disabled={!detail.review?.has}>
            {copyState === 'copied' ? <Check size={14} /> : <Clipboard size={14} />}
          </button>
          {copyState !== 'idle' && <span className={`copy-feedback copy-feedback--${copyState}`} role="status">{copyState === 'copied' ? 'Copied' : 'Copy failed'}</span>}
        </div>
        <div className="detail-properties">
          <label>Status
            <select aria-label="Status" value={['pending', 'reviewed', 'rejected'].includes(props.status) ? props.status : 'pending'} onChange={(event) => props.onPatch({ status: event.target.value as PrChanges['status'] })}>
              <option value="pending">Pending</option>
              <option value="reviewed">Reviewed</option>
              <option value="rejected">Rejected</option>
            </select>
            <ChevronDown size={11} />
          </label>
          <span className="head-sha" title={detail.head_sha}>Head {detail.head_sha?.slice(0, 8) || 'unknown'}</span>
        </div>
        {detail.review_status === 'running' && detail.review_progress && <div className="detail-review-progress"><RefreshCw size={12} className="spin" /><span>{detail.review_progress}</span></div>}
      </header>

      <nav className="detail-tabs" aria-label="Pull request details">
        {tabs.map((tab) => (
          <button key={tab.id} className={activeTab === tab.id ? 'is-active' : ''} onClick={() => props.onTab(tab.id)} aria-current={activeTab === tab.id ? 'page' : undefined}>
            {tab.label}
          </button>
        ))}
      </nav>

      <div className="detail-content">
        {error && <div className="inline-error" role="alert">{error}</div>}
        {activeTab === 'overview' && <div className="tab-stack"><ImportanceOverview importance={detail.importance} /></div>}
        {activeTab === 'review' && (
          <div className="tab-stack" aria-label="Pre-review">
            {(detail.review_status || detail.review_progress) && (
              <div className={`review-progress ${detail.review_status === 'failed' ? 'review-progress--error' : ''}`}>
                <RefreshCw size={14} className={detail.review_status === 'running' ? 'spin' : ''} />
                <div><strong>{detail.review_status || 'Review status'}</strong>{detail.review_progress && <p>{detail.review_progress}</p>}</div>
              </div>
            )}
            {reviewRunning && detail.review_log?.length > 0 && <ReviewLog lines={detail.review_log} />}
            {!detail.review?.has ? (
              <div className="empty-state empty-state--tab">
                {reviewRunning ? <RefreshCw size={26} className="spin" /> : <span className="empty-state__icon"><ShieldCheck size={28} /></span>}
                <h3>{reviewRunning ? 'Pre-review running' : 'No pre-review report'}</h3>
                <p>{reviewRunning ? 'The server is reviewing this head commit.' : 'Start a pre-review to get a quality score, risk flags, and line comments for this head commit.'}</p>
                {!reviewRunning && <button className="button button--small" onClick={props.onReview}><Play size={13} /> Start pre-review</button>}
              </div>
            ) : (
              <>
                <section className="review-overview">
                  <div className={`review-score review-score--${scoreTone(detail.review.score)}`}>
                    <strong>{formatMetric(detail.review.score)}</strong><span>/10 · Code quality</span>
                  </div>
                  <div className="review-meta">
                    {detail.review.size_line && <p>Size: {detail.review.size_line}</p>}
                    {detail.review.reviewed_at && <p>Reviewed {formatDateTime(detail.review.reviewed_at)}</p>}
                    <p title={detail.review.head_sha}>Head {detail.review.head_sha?.slice(0, 8) || 'unknown'} · {detail.review.scoring_version || 'standard scoring'}</p>
                  </div>
                </section>
                {detail.review.dimensions?.length > 0 && <QualityDimensions dimensions={detail.review.dimensions} language={props.language} />}
                <section className="detail-section">
                  <div className="section-heading"><h3>Review summary</h3></div>
                  <p className="review-summary prewrapped">{detail.review.summary || 'No summary was provided.'}</p>
                </section>
                {detail.review.flagged?.length > 0 && (
                  <section className="flagged">
                    <AlertTriangle size={15} />
                    <div><strong>Flagged files</strong><ul>{detail.review.flagged.map((flag, index) => <li key={`${flag}-${index}`}>{flag}</li>)}</ul></div>
                  </section>
                )}
                <section className="detail-section">
                  <div className="section-heading"><h3>Line comments</h3><span>{detail.review.comments?.length ?? 0}</span></div>
                  {detail.review.comments?.length ? (
                    <div className="review-comments">{detail.review.comments.map((comment, index) => <ReviewCommentCard comment={comment} key={`${comment.location}-${index}`} />)}</div>
                  ) : <div className="quiet-success"><CheckCircle2 size={16} />No actionable comments were generated.</div>}
                </section>
              </>
            )}
          </div>
        )}
        {activeTab === 'conversation' && (
          <section className="detail-section conversation">
            <div className="section-heading"><h3>Conversation</h3><span>{detail.convo?.length ?? 0}</span></div>
            {detail.convo?.length ? detail.convo.map((item, index) => (
              <article className="conversation-item" key={`${item.time}-${item.author}-${index}`}>
                {item.author ? <Avatar name={item.author} size="md" className="conversation-avatar" /> : <div className="conversation-avatar" aria-hidden="true">??</div>}
                <div className="conversation-item__body">
                  <div><strong>{item.author || 'Unknown author'}</strong>{item.kind && item.kind !== 'comment' && <span className="kind-badge">{item.kind}</span>}<time title={item.time}>{formatRelativeTime(item.time)}</time></div>
                  <div className="markdown-text prewrapped">{item.text || 'No text content.'}</div>
                </div>
              </article>
            )) : (
              <div className="empty-state empty-state--tab"><MessageSquareText size={26} /><h3>No conversation entries</h3><p>Comments, commits, and reviews will appear here.</p></div>
            )}
          </section>
        )}
        {activeTab === 'checks' && (
          <section className="detail-section">
            <div className="section-heading"><h3>Checks</h3><span>{detail.checks?.length ?? 0}</span></div>
            {detail.checks?.length ? (
              <div className="checks-list">{detail.checks.map((check: CheckRun, index) => {
                const name = unknownText(check.name ?? check.title, `Check ${index + 1}`);
                const state = checkState(check);
                const checkUrl = safeExternalUrl(typeof check.details_url === 'string' ? check.details_url : typeof check.url === 'string' ? check.url : undefined);
                return (
                  <article className="check-row" key={`${name}-${index}`}>
                    <span className={`check-row__icon check-row__icon--${state.tone}`}>
                      {state.tone === 'success' ? <CheckCircle2 size={15} /> : state.tone === 'failure' ? <XCircle size={15} /> : <Clock3 size={15} />}
                      <span>{state.label}</span>
                    </span>
                    <div><strong>{name}</strong><span>{unknownText(check.status)} · {state.conclusion}</span></div>
                    {checkUrl && <a className="icon-button" href={checkUrl} target="_blank" rel="noreferrer" aria-label={`Open ${name} on GitHub`}><ExternalLink size={14} /></a>}
                  </article>
                );
              })}</div>
            ) : <div className="empty-state empty-state--tab"><ListChecks size={26} /><h3>No checks reported</h3><p>This pull request does not have any check runs yet.</p></div>}
          </section>
        )}
        {activeTab === 'files' && (
          <section className="detail-section files-section">
            <div className="section-heading"><h3>Files changed</h3><span>{detail.files?.length ?? 0}</span></div>
            {detail.files?.length ? (
              <div className="files-list">{detail.files.map((file, index) => (
                <div className="file-entry" key={`${file.path}-${index}`}>
                  <button className={`file-row ${selectedFile === index ? 'is-active' : ''}`} onClick={() => setSelectedFile(selectedFile === index ? null : index)} disabled={!detail.has_diff} aria-expanded={detail.has_diff ? selectedFile === index : undefined} aria-controls={detail.has_diff ? `diff-file-${index}` : undefined}>
                    <ChevronDown size={13} className={selectedFile === index ? 'file-chevron is-open' : 'file-chevron'} />
                    <FileCode2 size={14} />
                    <span>{file.path}</span>
                    <small className="diff-add">+{file.adds}</small>
                    <small className="diff-del">−{file.dels}</small>
                  </button>
                  {selectedFile === index && detail.has_diff && <DiffViewer key={`${id}:${detail.head_sha}:${index}`} pr={detail} headSha={detail.head_sha} file={file} fileIndex={index} />}
                </div>
              ))}</div>
            ) : <div className="empty-state empty-state--tab"><Files size={26} /><h3>No changed files</h3><p>File information is not available for this pull request.</p></div>}
            {!detail.has_diff && <p className="field-help">Diff content is not available on the server.</p>}
          </section>
        )}
        {activeTab === 'kimi' && <Suspense fallback={<div className="centered-state"><RefreshCw className="spin" size={22} /><p>Loading terminal…</p></div>}><KimiTerminal pr={detail} enabled={props.kimiEnabled} theme={props.theme} /></Suspense>}
      </div>
    </aside>
  );
}
