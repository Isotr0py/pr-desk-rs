import { render, screen } from '@testing-library/react';
import { ApiClient } from '../lib/api';
import { makeRichReview } from '../test/fixtures';
import { ReviewReport } from '../components/ReviewReport';
import { applyReviewBundle, isPreviousReport } from './review';

function jsonResponse(body: unknown): Response {
  return new Response(JSON.stringify(body), { status: 200, headers: { 'Content-Type': 'application/json' } });
}

describe('review bundle report identity contract', () => {
  it('keeps report A previous and read-only under the latest failed run B through API normalization and reconciliation', async () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const runA = previous.run!;
    const reportA = previous.report!;
    const runB = { ...runA, id: 'run-B', status: 'failed', phase: 'failed', error: 'replacement run failed' };
    expect(runB.snapshot_id).toBe(reportA.snapshot_id);
    const payload = {
      run: runB,
      report_run_id: runA.id,
      report: reportA,
      activity: previous.activity,
      messages: previous.discussion,
      stale: false,
      read_only: false,
    };
    vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(jsonResponse(payload)));
    const key = { repo: 'acme/widgets', number: 42 };

    const bundle = await new ApiClient().reviewRun(key);
    expect(bundle.run?.id).toBe('run-B');
    expect(bundle.report_run_id).toBe(runA.id);
    const next = applyReviewBundle(previous, bundle, bundle.messages, 'head-old');

    expect(next.run).toMatchObject({ id: 'run-B', status: 'failed' });
    expect(next.report).toBe(bundle.report);
    expect(next.report_run_id).toBe(runA.id);
    expect(isPreviousReport(next)).toBe(true);
    render(<ReviewReport review={next} currentHead="head-old" language="en" onAnchor={vi.fn()} />);
    expect(screen.getByText('Previous report · read only')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Discuss/ })).not.toBeInTheDocument();
    expect(screen.getByText('h0002').tagName).toBe('CODE');
  });

  it('does not replace an explicit null report_run_id with the current run', async () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const runB = { ...previous.run!, id: 'run-B', status: 'failed' };
    vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(jsonResponse({
      run: runB,
      report_run_id: null,
      report: previous.report,
      activity: previous.activity,
      messages: [],
      stale: false,
      read_only: false,
    })));

    const bundle = await new ApiClient().reviewRun({ repo: 'acme/widgets', number: 42 });
    expect(bundle.report_run_id).toBeNull();
    const next = applyReviewBundle(previous, bundle, bundle.messages, 'head-old');

    expect(next.report_run_id).toBeNull();
    expect(isPreviousReport(next)).toBe(true);
  });

  it('uses the legacy activity fallback only when the server omits report_run_id', async () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const runA = previous.run!;
    const reportA = previous.report!;
    const runB = { ...runA, id: 'run-B', snapshot_id: 'snapshot-B', status: 'failed' };
    const payload = {
      run: runB,
      report: reportA,
      activity: previous.activity,
      messages: [],
      stale: false,
      read_only: false,
    };
    vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(jsonResponse(payload)));

    const bundle = await new ApiClient().reviewRun({ repo: 'acme/widgets', number: 42 });
    expect(bundle.report_run_id).toBeUndefined();
    const next = applyReviewBundle(previous, bundle, bundle.messages, 'head-old');

    expect(next.report_run_id).toBe(runA.id);
    expect(next.report_run_id).not.toBe(runB.id);
    expect(isPreviousReport(next)).toBe(true);
  });
});
