import { render, screen } from '@testing-library/react';
import { makeDetail, makeRichReview } from '../test/fixtures';
import type { DetailTab, PrDetail } from '../types';
import { DetailPanel } from './DetailPanel';
import { failedView } from '../state/viewState';

function detailPanel(detail: PrDetail, activeTab: DetailTab = 'overview', language = 'en') {
  return <DetailPanel
    detail={detail}
    loading={false}
    error={null}
    activeTab={activeTab}
    kimiEnabled={false}
    language={language}
    theme="dark"
    pending={new Set()}
    reviewDraft={{ text: '', anchor: {} }}
    reviewError={null}
    status="pending"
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
  />;
}

function renderDetail(detail: PrDetail, activeTab: DetailTab = 'overview') {
  return render(detailPanel(detail, activeTab));
}

describe('DetailPanel conversation avatars', () => {
  it('keeps a fallback for missing authors', () => {
    const { container, getByText } = renderDetail(makeDetail({
      convo: [{ kind: 'comment', author: '', time: '2026-12-01T12:00:00Z', text: 'Anonymous comment' }],
    }), 'conversation');

    expect(getByText('Unknown author')).toBeInTheDocument();
    expect(container.querySelector('.conversation-item .avatar')).not.toBeInTheDocument();
    expect(container.querySelector('.conversation-avatar')).toHaveTextContent('?');
  });
});

describe('DetailPanel importance overview', () => {
  it('passes importance scoring without duplicating the quality tab', () => {
    const base = makeDetail();
    const { container, getByText, queryByText } = renderDetail(makeDetail({
      importance: {
        score: 8.25,
        method: 'rules',
        version: 'v3',
        updated_at: '2026-12-01T10:00:00Z',
        factors: [],
      },
      review: { ...base.review, has: true, summary: 'Latest review summary' },
    }));

    expect(container.querySelector('.score-value')).toHaveTextContent('8.3/10');
    expect(getByText('Review priority')).toBeInTheDocument();
    expect(queryByText('Latest review summary')).not.toBeInTheDocument();
  });
});

describe('DetailPanel review quality', () => {
  it('passes the review score and language to quality dimensions', () => {
    const base = makeDetail();
    const { getByRole, getByText } = render(detailPanel(makeDetail({
      review: {
        ...base.review,
        has: true,
        score: 9,
        dimensions: [{ label: 'Readability', score: 9 }],
      },
    }), 'review', 'zh'));

    expect(getByText('9.0')).toBeInTheDocument();
    expect(getByRole('heading', { name: '质量分项（可读性 20% · 正确性风险 40% · 测试覆盖 20% · 安全 20%）' })).toBeInTheDocument();
  });
});

describe('DetailPanel runtime semantics', () => {
  it('distinguishes an unscored review from a zero score', () => {
    const base = makeDetail();
    const { container } = renderDetail(makeDetail({ review: { ...base.review, has: true, score: null } }), 'review');

    expect(container.querySelector('.review-score')).toHaveClass('review-score--missing');
    expect(container.querySelector('.review-score')).toHaveTextContent('—');
    expect(container.querySelector('.review-score')).not.toHaveTextContent('0.0');
  });

  it('disables duplicate reviews while one is queued or running', () => {
    renderDetail(makeDetail({ review_status: 'running', review_progress: 'Checking' }), 'review');
    expect(screen.getByRole('button', { name: 'Review running…' })).toBeDisabled();
    expect(screen.queryByRole('button', { name: 'Start review' })).not.toBeInTheDocument();
  });

  it('blocks rerun and discussion when outer running is newer than a completed run', () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const review = { ...previous, run: { ...previous.run!, status: 'complete', phase: 'complete' } };
    renderDetail(makeDetail({ review, review_status: 'running', review_progress: 'Replacement review', head_sha: 'head-old' }), 'review');

    expect(screen.getByRole('button', { name: 'Review running…' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Agents are working…' })).toBeDisabled();
  });

  it('uses raw_time for conversation timestamps', () => {
    const raw_time = new Date(Date.now() - 2 * 60 * 60 * 1000).toISOString();
    const { getByText } = renderDetail(makeDetail({ convo: [{ kind: 'comment', author: 'octocat', time: '1h', raw_time, text: 'Current time' }] }), 'conversation');
    expect(getByText('2h')).toBeInTheDocument();
    expect(getByText('2h')).not.toHaveTextContent('1h');
  });

  it.each([
    ['conversation', 'No conversation entries'],
    ['checks', 'No checks reported'],
    ['files', 'No changed files'],
    ['review', 'No review yet'],
  ] as const)('does not render a success empty state beside a %s error', (tab, emptyCopy) => {
    const state = failedView('load_failed', 'load failed', false);
    const section = { state, data: null };
    const { getAllByText, queryByText } = renderDetail(makeDetail({
      review_status: 'failed',
      review_progress: 'load failed',
      sections: {
        conversation: section,
        checks: section,
        files: section,
        importance: section,
        review: section,
      },
    }), tab);

    expect(getAllByText('load failed').length).toBeGreaterThan(0);
    expect(queryByText(emptyCopy)).not.toBeInTheDocument();
  });
});
