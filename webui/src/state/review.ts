import { prId } from '../lib/utils';
import type { PrKey, Review, ReviewBundle, ReviewComposerDraft, ReviewInteractionRequest, ReviewMessage } from '../types';

export function reviewDraftKey(key: PrKey, runId?: string | null, headSha?: string): string {
  return `${prId(key)}:${runId || 'new'}:${headSha || ''}`;
}

export function reviewErrorKey(key: PrKey, runId?: string | null): string {
  return `${prId(key)}:${runId || 'new'}`;
}

export function emptyReviewDraft(): ReviewComposerDraft {
  return { text: '', anchor: {} };
}

export function isPreviousReport(review: Review): boolean {
  return Boolean(review.run && review.report && review.report_run_id !== review.run.id);
}

export function reviewIsPending(review: Review, outerStatus = ''): boolean {
  return outerStatus === 'queued' || outerStatus === 'running'
    || review.run?.status === 'queued' || review.run?.status === 'running'
    || Boolean(review.discussion?.some((message) => message.status === 'queued' || message.status === 'running'));
}

export function applyReviewBundle(review: Review, bundle: ReviewBundle, messages: ReviewMessage[], currentHead: string): Review {
  const run = bundle.run;
  const report = bundle.report ?? review.report ?? null;
  const discussion = messages.filter((message) => run ? message.run_id === run.id : message.run_id === null);
  const runStale = Boolean(run?.head_sha && currentHead && run.head_sha !== currentHead);
  const stale = bundle.stale || runStale || Boolean(!run && (review.stale || review.stale_head));
  const retainedReportRunId = review.report_run_id ?? (review.report && run && review.run?.id === run.id ? run.id : null);
  let reportRunId = bundle.report_run_id !== undefined ? bundle.report_run_id : retainedReportRunId;
  if (bundle.report_run_id === undefined && bundle.report && run) {
    reportRunId = run.snapshot_id === bundle.report.snapshot_id
      ? run.id
      : bundle.activity[0]?.run_id ?? retainedReportRunId;
  }
  const next: Review = {
    ...review,
    has: review.has || Boolean(run || report),
    run,
    report_run_id: reportRunId,
    report,
    activity: bundle.activity,
    discussion,
    stale,
    read_only: bundle.read_only || stale,
  };
  if (bundle.report) {
    next.head_sha = bundle.report.head_sha;
    next.summary = bundle.report.summary;
    next.score = bundle.report.score;
    next.reviewed_at = run?.finished_at ?? run?.updated_at ?? review.reviewed_at;
  }
  return next;
}

export function optimisticReviewMessage(key: PrKey, runId: string | null, request: ReviewInteractionRequest, id: number): ReviewMessage {
  const timestamp = new Date().toISOString();
  return {
    id,
    run_id: runId,
    repo: key.repo,
    number: key.number,
    client_id: request.client_id,
    role: 'user',
    content: request.text,
    anchor: request.anchor,
    status: 'queued',
    draft: { request: { ...request, repo: key.repo, number: key.number } },
    response: null,
    error: null,
    created_at: timestamp,
    updated_at: timestamp,
  };
}

export function upsertReviewMessage(review: Review, message: ReviewMessage): Review {
  const messages = [...(review.discussion ?? [])];
  const index = messages.findIndex((item) => message.client_id ? item.client_id === message.client_id : item.id === message.id);
  if (index >= 0) {
    const previous = messages[index]!;
    messages[index] = { ...message, created_at: previous.created_at || message.created_at };
  } else {
    messages.push(message);
  }
  return { ...review, discussion: messages };
}
