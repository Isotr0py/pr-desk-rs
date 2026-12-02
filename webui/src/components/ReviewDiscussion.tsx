import { AlertTriangle, CheckCircle2, MessageSquare, RefreshCw, Send, X } from 'lucide-react';
import { useRef } from 'react';
import type { KeyboardEvent } from 'react';
import type { Review, ReviewAnchor, ReviewComposerDraft, ReviewMessage } from '../types';
import { formatDateTime } from '../lib/utils';
import { isPreviousReport, reviewIsPending } from '../state/review';
import { MarkdownContent } from './MarkdownContent';
import { ReviewCitation } from './ReviewReport';

interface ReviewDiscussionProps {
  review: Review;
  draft: ReviewComposerDraft;
  pending: boolean;
  running: boolean;
  error: string | null;
  onDraftChange: (draft: ReviewComposerDraft) => void;
  onSubmit: (draft: ReviewComposerDraft) => Promise<boolean>;
  onRetry: (message: ReviewMessage) => Promise<boolean>;
  onRun: () => void;
}

function AnchorBadge({ anchor, onClear }: { anchor: ReviewAnchor; onClear?: () => void }) {
  if (!anchor.finding_id && !anchor.hunk_id) return null;
  return <span className="review-anchor">{anchor.finding_id && <span>Finding <code>{anchor.finding_id}</code></span>}{anchor.hunk_id && <span>Hunk <code>{anchor.hunk_id}</code></span>}{onClear && <button type="button" className="icon-button" aria-label="Remove discussion anchor" onClick={onClear}><X size={13} /></button>}</span>;
}

function messageStatus(message: ReviewMessage) {
  const status = message.role === 'assistant' ? message.response?.status ?? message.status : message.status;
  if (status === 'queued' || status === 'running') return <span className="review-message__status is-pending"><RefreshCw size={12} className="spin" />{status === 'queued' ? 'Queued' : 'Processing'}</span>;
  if (status === 'failed' || status === 'draft') return <span className="review-message__status is-failed"><AlertTriangle size={12} />{status === 'draft' ? 'Interrupted · retry available' : 'Failed'}</span>;
  if (status === 'partial') return <span className="review-message__status">Partial response</span>;
  return null;
}

export function ReviewDiscussion({ review, draft, pending, running, error, onDraftChange, onSubmit, onRetry, onRun }: ReviewDiscussionProps) {
  const submitting = useRef(false);
  const run = review.run;
  const messages = review.discussion ?? [];
  const active = pending || running || reviewIsPending(review);
  const stale = Boolean(review.stale || review.read_only);
  const previousReport = isPreviousReport(review);
  const canDiscuss = !stale && !previousReport && (!run || (Boolean(review.report) && (run.status === 'complete' || run.status === 'partial')));
  const canSubmit = canDiscuss && Boolean(draft.text.trim()) && !active && !submitting.current;
  const agentRoles = new Map<string, string>();
  for (const agent of review.activity ?? []) agentRoles.set(agent.agent_id, agent.role);
  for (const agent of review.report?.orchestration.agents ?? []) agentRoles.set(agent.id, agent.role);

  function changeDraft(text: string) {
    onDraftChange({ ...draft, text, clientId: undefined });
  }

  function changeAnchor(anchor: ReviewAnchor) {
    onDraftChange({ ...draft, anchor, clientId: undefined });
  }

  async function submit() {
    if (!canSubmit || submitting.current) return;
    submitting.current = true;
    try {
      await onSubmit(draft);
    } finally {
      submitting.current = false;
    }
  }

  function keyboard(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      void submit();
    }
  }

  const title = run ? 'Discussion' : 'Review requirements';
  const placeholder = run ? 'Ask a follow-up or give feedback; optionally select a finding or hunk for context…' : 'Describe your review requirements; sending starts a dynamic multi-agent review…';
  const submitLabel = active ? 'Agents are working…' : run ? 'Send feedback' : 'Start with requirements';

  return (
    <section className="detail-section review-discussion" aria-label="Review discussion">
      <div className="section-heading"><h3><MessageSquare size={16} />{title}</h3><span>{messages.length}</span></div>
      {messages.length > 0 && <ol className="review-messages">{messages.map((message) => {
        const request = message.draft?.request;
        const retryable = (message.status === 'failed' || message.status === 'draft') && Boolean(request?.client_id);
        return <li className={`review-message review-message--${message.role}`} key={message.client_id ?? message.id}>
          <div className="review-message__meta"><strong>{message.role === 'user' ? 'You' : 'Review team'}</strong><time>{formatDateTime(message.created_at)}</time>{messageStatus(message)}</div>
          {message.anchor && <AnchorBadge anchor={message.anchor} />}
          <MarkdownContent>{message.content}</MarkdownContent>
          {message.role === 'assistant' && message.response?.participant_ids.length ? <div className="review-participants">{message.response.participant_ids.map((id) => <span key={id}>{agentRoles.get(id) ?? id}</span>)}</div> : null}
          {message.role === 'assistant' && message.response?.citations.map((citation) => <ReviewCitation key={`${citation.hunk_id}-${citation.start_line}-${citation.end_line}`} citation={citation} onAnchor={stale || previousReport ? undefined : changeAnchor} />)}
          {message.error && <p className="inline-error" role="alert">{message.error}</p>}
          {retryable && <button className="button button--small" disabled={active || stale} onClick={() => void onRetry(message)}><RefreshCw size={13} /> Retry</button>}
        </li>;
      })}</ol>}
      {messages.length === 0 && run && <p className="review-discussion__empty">No feedback yet. Ask a question, or select a finding or hunk for context.</p>}
      {error && <p className="inline-error" role="alert">{error}</p>}
      <form className="review-composer" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
        <AnchorBadge anchor={draft.anchor} onClear={() => changeAnchor({})} />
        <label htmlFor="review-discussion-input">{run ? 'Continuous feedback' : 'Review requirements'}</label>
        <textarea id="review-discussion-input" data-review-composer value={draft.text} onChange={(event) => changeDraft(event.target.value)} onKeyDown={keyboard} placeholder={placeholder} maxLength={16000} rows={4} disabled={pending} aria-keyshortcuts="Control+Enter Meta+Enter" required />
        <div className="review-composer__footer"><span>{stale ? 'This older head is read only. Run a new review first.' : active ? 'You can send when the current activity finishes; your draft is preserved here.' : !canDiscuss && run ? 'This run has no usable report. Retry the message or use Run review above.' : 'Ctrl/Cmd + Enter to send · drafts stay separate for each PR and run.'}</span><div>{(stale || (run && !canDiscuss && !active)) && <button type="button" className="button button--small" onClick={onRun} disabled={active}><RefreshCw size={13} />{stale ? 'Review current head' : 'Retry review'}</button>}<button className="button button--primary" type="submit" disabled={!canSubmit}>{active ? <RefreshCw size={14} className="spin" /> : <Send size={14} />}{submitLabel}</button></div></div>
      </form>
      {run?.status === 'partial' && <p className="review-partial-note"><AlertTriangle size={13} />This run is partial. Existing findings and the previous report remain available while you continue the discussion.</p>}
      {run?.status === 'complete' && <p className="sr-only"><CheckCircle2 size={13} />Review complete</p>}
    </section>
  );
}
