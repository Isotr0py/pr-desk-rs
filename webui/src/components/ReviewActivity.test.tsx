import { render, screen } from '@testing-library/react';
import { makeRichReview } from '../test/fixtures';
import { formatDateTime } from '../lib/utils';
import { ReviewActivity } from './ReviewActivity';

describe('ReviewActivity', () => {
  it('shows the live coordinator phase before role results arrive', () => {
    const review = makeRichReview();
    render(<ReviewActivity run={{ ...review.run!, status: 'running', phase: 'wave_1', agent_id: 'team', error: null }} activity={[]} progress="First wave is inspecting two hunks" />);

    expect(screen.getByText('Experts reviewing')).toBeInTheDocument();
    expect(screen.getByText('First wave is inspecting two hunks')).toBeInTheDocument();
    expect(screen.getByText(/team · review-run-42-old/)).toBeInTheDocument();
  });

  it('prioritizes outer running state and uses the run start timestamp', () => {
    const review = makeRichReview();
    const run = { ...review.run!, status: 'complete', phase: 'complete', started_at: '2026-01-01T00:00:01Z' };
    const { container } = render(<ReviewActivity run={run} activity={review.activity} status="running" progress="Replacement review queued" startedAt="2020-01-01T00:00:00Z" />);

    expect(container.querySelector('.review-activity')).toHaveClass('review-activity--running');
    expect(container.querySelector('.review-activity')).not.toHaveClass('review-activity--complete');
    expect(screen.queryByText('Review complete')).not.toBeInTheDocument();
    expect(container.querySelector('.review-activity__current')).toHaveTextContent(`Started ${formatDateTime(run.started_at)}`);
    expect(container.querySelector('.review-activity__current')).not.toHaveTextContent(`Started ${formatDateTime('2020-01-01T00:00:00Z')}`);
  });

  it('retains dynamic role failures and their errors in partial and stale runs', () => {
    const review = makeRichReview();
    render(<ReviewActivity run={review.run} activity={review.activity} />);

    expect(screen.getByText('Cache correctness')).toBeInTheDocument();
    expect(screen.getAllByText('Test coverage').length).toBeGreaterThan(0);
    expect(screen.getByText('Unknown hunk h9999')).toBeInTheDocument();
    expect(screen.getByText('Invalid references')).toBeInTheDocument();
  });
});
