import { fireEvent, render } from '@testing-library/react';
import { makeDetail } from '../test/fixtures';
import type { DetailTab, PrDetail } from '../types';
import { DetailPanel } from './DetailPanel';

function detailPanel(detail: PrDetail, activeTab: DetailTab = 'overview', focused = false, onToggleFocus = vi.fn(), language = 'en') {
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
    focused={focused}
    onToggleFocus={onToggleFocus}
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

describe('DetailPanel focus control', () => {
  it('toggles between expanding details and restoring the overlay view', () => {
    const detail = makeDetail();
    const onToggleFocus = vi.fn();
    const { getByRole, queryByRole, rerender } = render(detailPanel(detail, 'overview', false, onToggleFocus));

    const expand = getByRole('button', { name: 'Expand details to full width' });
    expect(expand).toHaveClass('detail-focus');
    expect(queryByRole('button', { name: 'Restore overlay view' })).not.toBeInTheDocument();
    fireEvent.click(expand);
    expect(onToggleFocus).toHaveBeenCalledOnce();

    rerender(detailPanel(detail, 'overview', true, onToggleFocus));
    expect(getByRole('button', { name: 'Restore overlay view' })).toHaveClass('detail-focus');
    expect(queryByRole('button', { name: 'Expand details to full width' })).not.toBeInTheDocument();
  });
});

describe('DetailPanel avatars', () => {
  it('renders the repository owner and pull request author avatars', () => {
    const { container } = renderDetail(makeDetail({ repo: 'acme/orbit', author: 'octocat' }));

    const ownerAvatar = container.querySelector('.detail-repo .avatar');
    expect(ownerAvatar).toHaveClass('avatar--org', 'avatar--sm');
    expect(ownerAvatar).toHaveAttribute('src', 'https://github.com/acme.png?size=128');

    const author = container.querySelector('.detail-author');
    expect(author).toHaveTextContent('octocat');
    const authorAvatar = author?.querySelector('.avatar');
    expect(authorAvatar).toHaveClass('avatar--user', 'avatar--sm');
    expect(authorAvatar).toHaveAttribute('src', 'https://github.com/octocat.png?size=128');
  });

  it('renders conversation avatars and keeps a fallback for missing authors', () => {
    const { container } = renderDetail(makeDetail({
      convo: [
        { kind: 'comment', author: 'octocat', time: '2026-12-01T10:00:00Z', text: 'First comment' },
        { kind: 'review', author: 'hubot', time: '2026-12-01T11:00:00Z', text: 'Second comment' },
        { kind: 'comment', author: '', time: '2026-12-01T12:00:00Z', text: 'Anonymous comment' },
      ],
    }), 'conversation');

    const avatars = container.querySelectorAll('.conversation-item .avatar');
    expect(avatars).toHaveLength(2);
    avatars.forEach((avatar) => expect(avatar).toHaveClass('avatar--user', 'avatar--md', 'conversation-avatar'));
    expect(avatars[0]).toHaveAttribute('src', 'https://github.com/octocat.png?size=128');
    expect(avatars[1]).toHaveAttribute('src', 'https://github.com/hubot.png?size=128');

    const anonymousAvatar = container.querySelectorAll('.conversation-item')[2].querySelector('.conversation-avatar');
    expect(anonymousAvatar).not.toHaveClass('avatar');
    expect(anonymousAvatar).toHaveTextContent('??');
  });

  it('shows initials when owner, author, or conversation avatar images fail', () => {
    const { container } = renderDetail(makeDetail({
      convo: [{ kind: 'comment', author: 'hubot', time: '2026-12-01T10:00:00Z', text: 'A comment' }],
    }), 'conversation');

    const images = container.querySelectorAll('img.avatar');
    expect(images).toHaveLength(3);
    images.forEach((image) => fireEvent.error(image));

    expect(container.querySelector('img.avatar')).not.toBeInTheDocument();
    const fallbacks = Array.from(container.querySelectorAll('.avatar')).map((avatar) => avatar.textContent?.toLowerCase());
    expect(fallbacks).toEqual(['a', 'o', 'h']);
  });
});


describe('DetailPanel importance overview', () => {
  it('uses grouped importance scoring and preserves the latest review section', () => {
    const base = makeDetail();
    const { container, getByText } = renderDetail(makeDetail({
      importance: {
        score: 8.25,
        method: 'rules',
        version: 'v3',
        updated_at: '2026-12-01T10:00:00Z',
        factors: [
          { group: 'how_bad', label: 'Severity', label_key: 'severity', points: 20, max_points: 30, evidence: 'Critical path', rule_evidence: '' },
          { group: 'how_bad', label: 'Severity', label_key: 'severity', points: 10, max_points: 10, evidence: 'Data loss possible', rule_evidence: '' },
        ],
      },
      review: { ...base.review, has: true, summary: 'Latest review summary' },
    }));

    expect(container.querySelector('.score-ring')).not.toBeInTheDocument();
    expect(container.querySelector('.score-value')).toHaveClass('score-value--high');
    expect(container.querySelector('.score-value')).toHaveTextContent('8.3/10');
    expect(container.querySelectorAll('.factor')).toHaveLength(1);
    expect(container.querySelector('.factor--how_bad .factor__top span')).toHaveTextContent('+3.0 / 4.0');
    expect(container.querySelector('.importance-segment--how_bad')).toHaveStyle({ width: '30%' });
    expect(getByText('2 factors')).toBeInTheDocument();
    expect(getByText('rules · v3')).toBeInTheDocument();
    expect(getByText('Latest review')).toBeInTheDocument();
    expect(getByText('Latest review summary')).toBeInTheDocument();
  });
});


describe('DetailPanel review quality', () => {
  it('shares score tones with the review score and localized quality dimensions', () => {
    const base = makeDetail();
    const { container, getByRole } = render(detailPanel(makeDetail({
      review: {
        ...base.review,
        has: true,
        score: 9,
        dimensions: [
          { label: 'Readability', score: 9 },
          { label: 'correctness_risk', score: 6 },
        ],
      },
    }), 'review', false, vi.fn(), 'zh'));

    expect(container.querySelector('.review-score')).toHaveClass('review-score--excellent');
    expect(getByRole('heading', { name: '质量分项（可读性 20% · 正确性风险 40% · 测试覆盖 20% · 安全 20%）' })).toBeInTheDocument();
    expect(container.querySelector('.dimension--excellent')).toHaveTextContent('可读性');
    expect(container.querySelector('.dimension--excellent > div > span')).toHaveStyle({ width: '90%' });
    expect(container.querySelector('.dimension--low')).toHaveTextContent('正确性风险');
    expect(container.querySelector('.dimension--low > div > span')).toHaveStyle({ width: '60%' });
  });
});
