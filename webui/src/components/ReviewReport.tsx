import { AlertTriangle, CheckCircle2, ChevronDown, MessageSquare, ShieldCheck, XCircle } from 'lucide-react';
import type { DiffLine, Review, ReviewAnchor, ReviewComment, SourceCitation } from '../types';
import { formatDateTime, formatMetric, isLegacyReview, scoreTone } from '../lib/utils';
import { isPreviousReport } from '../state/review';
import { DiffLines } from './DiffLines';
import { MarkdownContent } from './MarkdownContent';
import { QualityDimensions } from './QualityDimensions';

interface ReviewReportProps {
  review: Review;
  currentHead: string;
  language: string;
  running?: boolean;
  onAnchor: (anchor: ReviewAnchor) => void;
}

const verdictLabels: Record<string, string> = {
  ready: 'Ready to merge',
  needs_changes: 'Changes needed',
  needs_discussion: 'Discussion needed',
};

const statusLabels: Record<string, string> = {
  complete: 'Complete',
  partial: 'Partial result',
  inspected: 'Inspected',
  not_run: 'Not run',
  failed: 'Failed',
};

function label(value: string): string {
  return statusLabels[value] ?? value.replaceAll('_', ' ');
}

function validationLabel(value: string): string {
  if (value === 'partial') return 'Partially inspected';
  if (value === 'failed') return 'Validation failed';
  return label(value);
}

function EmptyReport({ running }: { running: boolean }) {
  return <section className="review-empty"><ShieldCheck size={25} /><div><h3>{running ? 'Review is running' : 'No review yet'}</h3><p>{running ? 'The report will appear here when it is ready; live activity keeps updating.' : 'Describe what the agents should examine below. Your requirements start a review; later messages continue the same discussion.'}</p></div></section>;
}

export function citationLines(citation: SourceCitation): DiffLine[] {
  return citation.excerpt.split('\n').filter(Boolean).map((line) => {
    const match = /^(\d+) \| (.*)$/.exec(line);
    const text = match?.[2] ?? line;
    return {
      kind: text.startsWith('+') ? 'add' : text.startsWith('-') ? 'del' : 'ctx',
      text,
      number: match ? Number(match[1]) : null,
    };
  });
}

export function ReviewCitation({ citation, findingId, onAnchor }: {
  citation: SourceCitation;
  findingId?: string;
  onAnchor?: (anchor: ReviewAnchor) => void;
}) {
  const range = citation.start_line === citation.end_line
    ? String(citation.start_line)
    : `${citation.start_line}–${citation.end_line}`;
  return (
    <figure className="review-citation">
      <figcaption>
        <div><code>{citation.path}:{range}</code><span>{citation.hunk_id} · verified {citation.side} lines</span></div>
        {onAnchor && <button className="text-button" aria-label={`Discuss hunk ${citation.hunk_id}`} onClick={() => onAnchor({ finding_id: findingId, hunk_id: citation.hunk_id })}><MessageSquare size={13} /> Discuss</button>}
      </figcaption>
      <DiffLines lines={citationLines(citation)} />
    </figure>
  );
}

function LegacyComment({ comment }: { comment: ReviewComment }) {
  return (
    <article className={`review-comment review-comment--${comment.severity.toLowerCase()}`}>
      <div className="review-comment__header"><strong>{comment.severity}</strong><span>{comment.category}</span></div>
      {comment.location && <code className="review-comment__location">{comment.location}</code>}
      <MarkdownContent>{comment.content}</MarkdownContent>
    </article>
  );
}

function LegacyScore({ review, language }: { review: Review; language: string }) {
  return (
    <div className="review-legacy-score">
      <section className="review-overview">
        <div className={`review-score ${review.score === null ? 'review-score--missing' : `review-score--${scoreTone(review.score)}`}`}><strong>{formatMetric(review.score)}</strong><span>Quality score</span></div>
        <div><span className="eyebrow">Head {review.head_sha.slice(0, 8) || 'unknown'}</span><h3>{review.size_line || 'Structured code review'}</h3><p>Reviewed {formatDateTime(review.reviewed_at)} · {review.scoring_version || 'standard scoring'}</p>{isLegacyReview(review) && <span className="provenance-badge">Legacy score</span>}</div>
      </section>
      {review.dimensions.length > 0 && <QualityDimensions dimensions={review.dimensions} language={language} />}
    </div>
  );
}

function LegacyReport({ review, currentHead, language }: Omit<ReviewReportProps, 'onAnchor'>) {
  const stale = review.stale || review.stale_head || Boolean(review.head_sha && currentHead && review.head_sha !== currentHead);
  return (
    <div className="review-legacy-fallback">
      <div className="review-readonly-note"><ShieldCheck size={16} /><span>Legacy report (read-only fallback)</span>{stale && <span className="provenance-badge">Review of an older head</span>}</div>
      <LegacyScore review={review} language={language} />
      {review.flagged.length > 0 && <section className="flagged"><AlertTriangle size={17} /><div><strong>Review flags</strong><ul>{review.flagged.map((flag, index) => <li key={`${flag}-${index}`}>{flag}</li>)}</ul></div></section>}
      <section className="detail-section"><div className="section-heading"><h3>Summary</h3></div>{review.summary ? <MarkdownContent>{review.summary}</MarkdownContent> : <p className="muted">No summary was provided.</p>}</section>
      <section className="detail-section"><div className="section-heading"><h3>Review comments</h3><span>{review.comments.length}</span></div>{review.comments.length ? <div className="review-comments">{review.comments.map((comment, index) => <LegacyComment comment={comment} key={`${comment.location}-${index}`} />)}</div> : <div className="quiet-success"><CheckCircle2 size={18} />No actionable comments were generated.</div>}</section>
    </div>
  );
}

export function ReviewReport({ review, currentHead, language, running = false, onAnchor }: ReviewReportProps) {
  const report = review.report;
  if (!report) {
    const hasLegacyContent = review.has && (!review.run || Boolean(review.reviewed_at || review.summary || review.score !== null || review.size_line || review.dimensions.length || review.flagged.length || review.comments.length));
    if (!hasLegacyContent) return <EmptyReport running={running || review.run?.status === 'queued' || review.run?.status === 'running'} />;
    return <LegacyReport review={review} currentHead={currentHead} language={language} />;
  }

  const previousReport = isPreviousReport(review);
  const stale = review.stale || review.read_only || Boolean(report.head_sha && currentHead && report.head_sha !== currentHead);
  const canAnchor = !previousReport && !review.read_only && !stale ? onAnchor : undefined;
  const coverage = report.coverage;
  return (
    <div className="review-report">
      <section className={`review-verdict review-verdict--${report.verdict}`}>
        <div className="review-verdict__heading"><div><span className="eyebrow">Review verdict</span><h3>{verdictLabels[report.verdict] ?? label(report.verdict)}</h3></div><span className={`review-status review-status--${report.status}`}>{label(report.status)}</span></div>
        <MarkdownContent>{report.summary || 'No summary was provided.'}</MarkdownContent>
        <div className="review-provenance"><span>Head <code>{report.head_sha || 'unknown'}</code></span><span>Captured {formatDateTime(report.captured_at)}</span>{previousReport ? <span className="provenance-badge">Previous report · read only</span> : stale && <span className="provenance-badge">Review of an older head</span>}{!previousReport && review.read_only && <span className="provenance-badge">Read-only</span>}</div>
      </section>

      <section className="detail-section review-change-guide">
        <div className="section-heading"><h3>Core changes</h3><span>{report.change_guide.length}</span></div>
        {report.change_guide.length ? report.change_guide.map((entry, index) => (
          <article className="review-change" key={`${entry.title}-${index}`}>
            <h4>{entry.title}</h4><MarkdownContent>{entry.detail}</MarkdownContent>
            {entry.citations.map((citation) => <ReviewCitation key={`${citation.hunk_id}-${citation.start_line}-${citation.end_line}`} citation={citation} onAnchor={canAnchor} />)}
          </article>
        )) : <p className="muted">No reviewable text changes were found.</p>}
      </section>

      <section className="detail-section review-findings">
        <div className="section-heading"><h3>Findings</h3><span>{report.findings.length}</span></div>
        {report.findings.length ? report.findings.map((finding) => (
          <article className={`review-finding review-finding--${finding.severity}`} key={finding.id}>
            <div className="review-finding__meta"><span className="severity-badge">{finding.severity === 'critical' || finding.severity === 'high' ? <XCircle size={14} /> : <AlertTriangle size={14} />}{finding.severity}</span><span>{finding.category}</span>{finding.agent_ids.map((agent) => <code key={agent}>{agent}</code>)}</div>
            <h4>{finding.title}</h4><MarkdownContent>{finding.detail}</MarkdownContent>
            {finding.suggestion && <div className="review-suggestion"><strong>Suggested next step</strong><MarkdownContent>{finding.suggestion}</MarkdownContent></div>}
            {finding.citations.map((citation) => <ReviewCitation key={`${citation.hunk_id}-${citation.start_line}-${citation.end_line}`} citation={citation} findingId={finding.id} onAnchor={canAnchor} />)}
            {canAnchor && <button className="text-button review-finding__discuss" onClick={() => canAnchor({ finding_id: finding.id })}><MessageSquare size={13} /> Discuss finding</button>}
          </article>
        )) : <div className="quiet-success"><CheckCircle2 size={18} />No verified findings.</div>}
      </section>

      <div className="review-evidence-grid">
        <section className="detail-section review-validation">
          <div className="section-heading"><h3>Validation</h3><span className={`review-status review-status--${report.validation.status}`}>{validationLabel(report.validation.status)}</span></div>
          {report.validation.checks.length ? <ul className="review-checks">{report.validation.checks.map((check, index) => <li key={`${check.name}-${index}`}><div><strong>{check.name}</strong><span className={`review-status review-status--${check.status}`}>{validationLabel(check.status)}</span></div><p>{check.detail}</p>{check.agent_id && <code>{check.agent_id}</code>}</li>)}</ul> : <p className="muted">No validation checks were reported.</p>}
          {report.validation.note && <MarkdownContent>{report.validation.note}</MarkdownContent>}
        </section>
        <section className="detail-section review-coverage">
          <div className="section-heading"><h3>Coverage</h3></div>
          <p><strong>Covered {coverage.covered_hunks}/{coverage.total_hunks} real hunks ({coverage.percent.toFixed(1)}%)</strong></p>
          <progress max={100} value={coverage.percent} aria-label="Reviewed hunk coverage" />
          {coverage.files.length > 0 && <ul className="review-coverage__files">{coverage.files.map((file) => <li key={file.path}><code>{file.path}</code><span>{file.covered_hunks}/{file.total_hunks}</span></li>)}</ul>}
          {coverage.uncovered_hunk_ids.length > 0 && <div className="review-uncovered"><strong>Uncovered hunks</strong><div>{coverage.uncovered_hunk_ids.map((hunk) => canAnchor ? <button className="text-button" key={hunk} onClick={() => canAnchor({ hunk_id: hunk })}>{hunk}</button> : <code key={hunk}>{hunk}</code>)}</div></div>}
          {coverage.excluded_files.length > 0 && <div className="review-excluded"><strong>Excluded files</strong>{coverage.excluded_files.map((file) => <p key={file.path}><code>{file.path}</code> · {file.reason.replaceAll('_', ' ')}</p>)}</div>}
        </section>
      </div>

      <details className="review-disclosure review-orchestration">
        <summary><span>Orchestration and live activity</span><span>Coordinator calls {report.orchestration.calls_used}/{report.orchestration.max_calls} · {report.orchestration.rounds.length} rounds <ChevronDown size={14} /></span></summary>
        <div className="review-disclosure__body">
          {report.orchestration.warnings.map((warning, index) => <p className="review-warning" role="status" key={`${warning}-${index}`}><AlertTriangle size={14} />{warning}</p>)}
          {report.orchestration.agents.map((agent) => <article className="review-agent-record" key={agent.id}><div><strong>{agent.role}</strong><code>{agent.id}</code><span className={`review-status review-status--${agent.status}`}>{label(agent.status)}</span></div><p>{agent.focus}</p>{agent.summary && <MarkdownContent>{agent.summary}</MarkdownContent>}<footer><span>Round {agent.round}</span><span>{agent.hunk_ids.length} hunks</span>{agent.coverage_fill && <span>Coverage follow-up</span>}</footer>{agent.error && <p className="inline-error">{agent.error}</p>}</article>)}
        </div>
      </details>

      {(review.score !== null || review.dimensions.length > 0 || review.size_line || review.scoring_version) && <details className="review-disclosure review-old-score">
        <summary><span>Legacy score</span><span>{formatMetric(review.score)} / 10 <ChevronDown size={14} /></span></summary>
        <div className="review-disclosure__body"><LegacyScore review={review} language={language} /></div>
      </details>}
    </div>
  );
}
