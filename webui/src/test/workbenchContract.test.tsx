import { render, screen } from '@testing-library/react';
import { ApiClient } from '../lib/api';
import { conversationTime } from '../lib/utils';
import { DetailPanel } from '../components/DetailPanel';
import type { DetailTab, PrDetail } from '../types';
import fixture from './fixtures/workbench-detail.json';

async function sharedDetail(): Promise<PrDetail> {
  vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify(fixture), {
    status: 200,
    headers: { 'Content-Type': 'application/json' },
  })));
  return new ApiClient().pr({ repo: 'acme/widgets', number: 42 });
}

function renderDetail(detail: PrDetail, activeTab: DetailTab) {
  return render(<DetailPanel
    detail={detail}
    loading={false}
    error={null}
    activeTab={activeTab}
    kimiEnabled={false}
    language="en"
    theme="dark"
    pending={new Set()}
    reviewDraft={{ text: '', anchor: {} }}
    reviewError={null}
    status={detail.status ?? 'pending'}
    focused={false}
    onToggleFocus={vi.fn()}
    onTab={vi.fn()}
    onClose={vi.fn()}
    onPatch={vi.fn()}
    onRefresh={vi.fn()}
    onReview={vi.fn()}
    onReviewDraftChange={vi.fn()}
    onReviewInteraction={vi.fn().mockResolvedValue(true)}
    onRetryReviewInteraction={vi.fn().mockResolvedValue(true)}
  />);
}

describe('shared workbench detail fixture', () => {
  it('preserves null, zero, partial, stale, and raw timestamp semantics', async () => {
    const detail = await sharedDetail();

    expect(detail.priority_label).toBe('P0');
    expect(detail.importance.score).toBe(0);
    expect(detail.review.score).toBeNull();
    expect(detail.view).toMatchObject({ content: 'partial', pending: true, stale: true });
    expect(detail.sections?.files.state.error?.code).toBe('invalid_files_json');
    expect(detail.checks.map((check) => check.normalized)).toEqual(['pending', 'failure', 'success']);
    expect(conversationTime(detail.convo[0]!)).not.toBe('1h');
    expect(conversationTime(detail.convo[0]!)).not.toBe('—');
  });

  it('round-trips and renders dynamic agents, verified hunks, and persistent discussion', async () => {
    const detail = await sharedDetail();
    expect(detail.review.run?.id).toBe('review-run-42-old');
    expect(detail.review.report_run_id).toBe('review-run-42-old');
    expect(detail.review.report?.findings[0]?.citations[0]?.excerpt).toContain('+refresh();');
    expect(detail.review.activity?.map((agent) => agent.agent_id)).toEqual(['cache-expert', 'test-expert']);
    expect(detail.review.discussion?.map((message) => message.role)).toEqual(['user', 'assistant']);

    renderDetail(detail, 'review');
    expect(screen.getByRole('heading', { name: 'Changes needed' })).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Invalidation can race a refresh' })).toBeInTheDocument();
    expect(screen.getAllByText('+notify_waiters();').length).toBeGreaterThan(0);
    expect(screen.getAllByText('Unknown hunk h9999').length).toBeGreaterThan(0);
    expect(screen.getByText('Explain the cache race')).toBeInTheDocument();
    expect(screen.getByRole('progressbar', { name: 'Reviewed hunk coverage' })).toHaveValue(50);
  });

  it('renders an unscored stale review without turning it into zero', async () => {
    const detail = await sharedDetail();
    const { container } = renderDetail(detail, 'review');

    expect(container.querySelector('.review-score')).toHaveClass('review-score--missing');
    expect(screen.getByText('Review of an older head')).toBeInTheDocument();
    expect(screen.getAllByText('Legacy score').length).toBeGreaterThan(0);
    expect(screen.getByText('Review was generated for an older head.')).toBeInTheDocument();
  });

  it('renders file errors and partial diff state instead of a false empty success', async () => {
    renderDetail(await sharedDetail(), 'files');

    expect(screen.getByText('expected a JSON array')).toBeInTheDocument();
    expect(screen.queryByText('No changed files')).not.toBeInTheDocument();
    expect(screen.queryByText(/Diff content is not available yet/)).not.toBeInTheDocument();
  });

  it('renders normalized check states from the shared response', async () => {
    renderDetail(await sharedDetail(), 'checks');

    expect(screen.getByText('in_progress · Running')).toBeInTheDocument();
    expect(screen.getByText('completed · Failed')).toBeInTheDocument();
    expect(screen.getByText('completed · Passed')).toBeInTheDocument();
  });
});
