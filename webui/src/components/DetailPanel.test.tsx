import { render } from '@testing-library/react';
import { makeDetail } from '../test/fixtures';
import type { DetailTab, PrDetail } from '../types';
import { DetailPanel } from './DetailPanel';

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
    status="pending"
    focused={false}
    onToggleFocus={vi.fn()}
    onTab={vi.fn()}
    onClose={vi.fn()}
    onPatch={vi.fn()}
    onRefresh={vi.fn()}
    onReview={vi.fn()}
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
    expect(container.querySelector('.conversation-avatar')).toHaveTextContent('??');
  });
});

describe('DetailPanel importance overview', () => {
  it('passes importance scoring and preserves the latest review section', () => {
    const base = makeDetail();
    const { container, getByText } = renderDetail(makeDetail({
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
    expect(getByText('Latest review')).toBeInTheDocument();
    expect(getByText('Latest review summary')).toBeInTheDocument();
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
