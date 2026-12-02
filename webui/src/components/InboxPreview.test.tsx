import { fireEvent, render, screen } from '@testing-library/react';
import type { InboxRow, NotificationPreview } from '../types';
import { readyView } from '../state/viewState';
import { InboxPreview } from './InboxPreview';

const row: InboxRow = {
  id: '123',
  repo: 'acme/orbit',
  number: 42,
  title: 'Review requested',
  state: 'open',
  kind: 'PullRequest',
  reason: 'review_requested',
  updated_at: '2026-12-01T10:00:00Z',
  unread: false,
  url: 'https://github.com/acme/orbit/pull/42',
  added: false,
};

function makePreview(overrides: Partial<NotificationPreview> = {}): NotificationPreview {
  return {
    thread_id: '123',
    repo: 'acme/orbit',
    number: 42,
    kind: 'PullRequest',
    title: 'Review requested',
    url: row.url,
    state: 'open',
    added: false,
    view: readyView(true),
    conversation: {
      state: readyView(true),
      data: [{ kind: 'comment', author: 'octocat', time: '1h', raw_time: '2026-12-01T10:00:00Z', text: '**Looks good**' }],
    },
    files: { state: readyView(false), data: [] },
    diff: {
      state: readyView(true),
      data: [{ path: 'src/example.ts', lines: [{ kind: 'add', text: '+new', number: 1 }] }],
    },
    ...overrides,
  };
}

function renderPreview(preview: NotificationPreview | null, currentRow = row, loading = false) {
  const onAddReview = vi.fn();
  const result = render(<InboxPreview row={currentRow} preview={preview} loading={loading} error={null} pending={new Set()} onClose={vi.fn()} onRefresh={vi.fn()} onAddReview={onAddReview} />);
  return { ...result, onAddReview };
}

describe('InboxPreview', () => {
  it('renders shared conversation and inline diff content', () => {
    const { container, onAddReview } = renderPreview(makePreview());
    expect(screen.getByText('Looks good')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Add to queue' })).toBeInTheDocument();

    fireEvent.click(screen.getByRole('tab', { name: /Files/ }));
    fireEvent.click(screen.getByRole('button', { name: /src\/example.ts/ }));
    expect(screen.getByText('+new')).toBeInTheDocument();
    expect(container.querySelectorAll('.diff-line__sign')).toHaveLength(0);

    fireEvent.click(screen.getByRole('button', { name: 'Add to queue' }));
    expect(onAddReview).toHaveBeenCalledWith(row);
  });

  it('supports non-PR previews without offering the PR queue action', () => {
    const issue = { ...row, kind: 'Issue', url: 'https://github.com/acme/orbit/issues/42' };
    renderPreview(makePreview({ kind: 'Issue' }), issue);
    expect(screen.queryByRole('button', { name: 'Add to queue' })).not.toBeInTheDocument();
    expect(screen.getByRole('tab', { name: /Files/ })).toBeInTheDocument();
  });

  it('shows a genuine loading state before preview data arrives', () => {
    renderPreview(null, row, true);
    expect(screen.getByText('Loading…')).toBeInTheDocument();
    expect(screen.queryByText('No conversation entries')).not.toBeInTheDocument();
  });
});
