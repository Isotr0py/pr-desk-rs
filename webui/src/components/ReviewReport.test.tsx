import { fireEvent, render, screen } from '@testing-library/react';
import { makeRichReview } from '../test/fixtures';
import { ReviewReport } from './ReviewReport';

describe('ReviewReport', () => {
  it('keeps the shared verdict, real hunk, findings, evidence, and disclosure order', () => {
    const onAnchor = vi.fn();
    const review = makeRichReview({ stale: false, read_only: false });
    const { container } = render(<ReviewReport review={review} currentHead="head-old" language="en" onAnchor={onAnchor} />);

    expect(Array.from(container.querySelector('.review-report')!.children).map((element) => element.className)).toEqual([
      'review-verdict review-verdict--needs_changes',
      'detail-section review-change-guide',
      'detail-section review-findings',
      'review-evidence-grid',
      'review-disclosure review-orchestration',
      'review-disclosure review-old-score',
    ]);
    expect(screen.getByRole('heading', { name: 'Changes needed' })).toBeInTheDocument();
    expect(screen.getAllByText('+refresh();')[0]!.closest('.diff-line')).toHaveTextContent('11+refresh();');
    expect(screen.getByRole('heading', { name: 'Invalidation can race a refresh' })).toBeInTheDocument();
    expect(screen.getByRole('progressbar', { name: 'Reviewed hunk coverage' })).toHaveValue(50);
    expect(screen.getByText('The invalidation regression test was not run.')).toBeInTheDocument();
    expect(container.querySelector('.review-orchestration')).not.toHaveAttribute('open');
    expect(container.querySelector('.review-old-score')).not.toHaveAttribute('open');
    expect(screen.queryByText(/agent_ids|payload_hash|"citations"/)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Discuss finding' }));
    expect(onAnchor).toHaveBeenLastCalledWith({ finding_id: 'finding-cache-invalidation' });
    fireEvent.click(screen.getAllByRole('button', { name: 'Discuss hunk h0001' })[0]!);
    expect(onAnchor).toHaveBeenLastCalledWith({ finding_id: undefined, hunk_id: 'h0001' });
  });

  it('marks a retained previous report without hiding its verified content', () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const run = { ...previous.run!, id: 'run-new', snapshot_id: 'snapshot-new', status: 'running', phase: 'planning' };
    render(<ReviewReport review={{ ...previous, run }} currentHead="head-old" language="en" onAnchor={vi.fn()} />);

    expect(screen.getByText('Previous report · read only')).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Invalidation can race a refresh' })).toBeInTheDocument();
  });

  it('uses report_run_id to reject anchors for a previous report from the same snapshot', () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const run = { ...previous.run!, id: 'review-run-new', status: 'complete', phase: 'complete' };
    expect(run.snapshot_id).toBe(previous.report!.snapshot_id);
    expect(run.head_sha).toBe(previous.report!.head_sha);

    render(<ReviewReport review={{ ...previous, run }} currentHead="head-old" language="en" onAnchor={vi.fn()} />);

    expect(screen.getByText('Previous report · read only')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Discuss/ })).not.toBeInTheDocument();
    expect(screen.getByText('h0002').tagName).toBe('CODE');
  });

  it('keeps a stale structured report visible but read-only', () => {
    render(<ReviewReport review={makeRichReview()} currentHead="head-current" language="en" onAnchor={vi.fn()} />);

    expect(screen.getByText('Review of an older head')).toBeInTheDocument();
    expect(screen.getByText('Read-only', { exact: true })).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Invalidation can race a refresh' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Discuss/ })).not.toBeInTheDocument();
    expect(screen.getByText('h0002')).toBeInTheDocument();
  });
});
