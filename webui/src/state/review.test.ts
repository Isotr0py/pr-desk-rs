import { makeRichReview } from '../test/fixtures';
import { applyReviewBundle, isPreviousReport, optimisticReviewMessage, reviewIsPending, upsertReviewMessage } from './review';

describe('review bundle reconciliation', () => {
  it('retains the old report during a replacement run and keeps only current-run messages', () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const nextRun = { ...previous.run!, id: 'run-new', status: 'running', phase: 'planning', finished_at: null };
    const nextMessage = optimisticReviewMessage({ repo: 'acme/widgets', number: 42 }, nextRun.id, { client_id: 'web-new', text: 'New requirements', anchor: {}, retry: false }, -1);

    const next = applyReviewBundle(previous, { run: nextRun, report: null, activity: [], messages: [...previous.discussion!, nextMessage], stale: false, read_only: false }, [...previous.discussion!, nextMessage], 'head-old');

    expect(next.run?.id).toBe('run-new');
    expect(next.report).toBe(previous.report);
    expect(next.report_run_id).toBe(previous.run!.id);
    expect(isPreviousReport(next)).toBe(true);
    expect(next.activity).toEqual([]);
    expect(next.discussion).toEqual([nextMessage]);
    expect(next.read_only).toBe(false);
    expect(next.report?.findings[0]?.citations[0]?.excerpt).toContain('+refresh();');
  });

  it('marks a run from an older head read-only without discarding its content', () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const next = applyReviewBundle(previous, { run: previous.run!, report: previous.report!, activity: previous.activity!, messages: previous.discussion!, stale: true, read_only: true }, previous.discussion!, 'head-current');

    expect(next.stale).toBe(true);
    expect(next.read_only).toBe(true);
    expect(next.discussion).toHaveLength(2);
    expect(next.report?.summary).toBe(previous.report?.summary);
  });

  it('binds a newly returned report to its producing run even when the snapshot is unchanged', () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const nextRun = { ...previous.run!, id: 'run-new', status: 'complete' };
    const next = applyReviewBundle(previous, { run: nextRun, report: previous.report!, activity: previous.activity!, messages: previous.discussion!, stale: false, read_only: false }, previous.discussion!, 'head-old');

    expect(next.report_run_id).toBe('run-new');
    expect(isPreviousReport(next)).toBe(false);
  });

  it('treats outer queued or running as pending despite an old completed run', () => {
    const previous = makeRichReview();
    const review = { ...previous, run: { ...previous.run!, status: 'complete' } };

    expect(reviewIsPending(review, 'running')).toBe(true);
    expect(reviewIsPending(review, 'queued')).toBe(true);
    expect(reviewIsPending(review, 'done')).toBe(false);
  });

  it('updates optimistic messages by client identity instead of duplicating them', () => {
    const previous = makeRichReview();
    const request = { client_id: 'web-retry', text: 'Question', anchor: {}, retry: false };
    const optimistic = optimisticReviewMessage({ repo: 'acme/widgets', number: 42 }, previous.run!.id, request, -1);
    const withOptimistic = upsertReviewMessage(previous, optimistic);
    const completed = { ...optimistic, id: 9, status: 'complete' };
    const next = upsertReviewMessage(withOptimistic, completed);

    expect(next.discussion?.filter((message) => message.client_id === 'web-retry')).toHaveLength(1);
    expect(next.discussion?.find((message) => message.client_id === 'web-retry')).toMatchObject({ id: 9, status: 'complete' });
  });
});
