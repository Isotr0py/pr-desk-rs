import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { makeInbox } from '../test/fixtures';
import type { InboxRow } from '../types';
import { InboxPanel } from './InboxPanel';

const notification: InboxRow = {
  id: 'thread/1',
  repo: 'acme/orbit',
  title: 'Review requested: Improve routing',
  state: 'open',
  kind: 'PullRequest',
  reason: 'review_requested',
  updated_at: '2026-12-01T10:00:00Z',
  unread: true,
  url: 'https://github.com/acme/orbit/pull/42',
  added: false,
};

describe('InboxPanel', () => {
  it('invokes read, queue, and refresh operations for notification rows', async () => {
    const user = userEvent.setup();
    const onRead = vi.fn();
    const onAddReview = vi.fn();
    const onRefresh = vi.fn();
    render(<InboxPanel inbox={makeInbox({ rows: [notification] })} loading={false} pending={new Set()} onRefresh={onRefresh} onRead={onRead} onReadAll={vi.fn()} onAddReview={onAddReview} />);

    await user.click(screen.getByRole('button', { name: 'Add to queue' }));
    await user.click(screen.getByRole('button', { name: `Mark ${notification.title} as read` }));
    await user.click(screen.getByRole('button', { name: 'Refresh' }));

    expect(onAddReview).toHaveBeenCalledWith(notification);
    expect(onRead).toHaveBeenCalledWith(notification);
    expect(onRefresh).toHaveBeenCalledWith({ all: false });
    expect(screen.getByRole('link', { name: `Open ${notification.title} on GitHub` })).toHaveAttribute('href', notification.url);
  });

  it('requests All and Unread modes from the server without redundant calls', async () => {
    const user = userEvent.setup();
    const onRefresh = vi.fn();
    const read = { ...notification, id: 'read-thread', title: 'Already read', unread: false, added: true };
    const props = { loading: false, pending: new Set<string>(), onRefresh, onRead: vi.fn(), onReadAll: vi.fn(), onAddReview: vi.fn() };
    const { rerender } = render(<InboxPanel inbox={makeInbox({ rows: [notification, read], all: false })} {...props} />);

    expect(screen.getByRole('button', { name: 'Unread 1' })).toHaveAttribute('aria-pressed', 'true');
    expect(screen.queryByText('Already read')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'All 2' }));
    expect(onRefresh).toHaveBeenNthCalledWith(1, { all: true });
    expect(screen.getByText('Already read')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'All 2' }));
    expect(onRefresh).toHaveBeenCalledTimes(1);

    rerender(<InboxPanel inbox={makeInbox({ rows: [notification, read], all: true })} {...props} />);
    expect(screen.getByRole('button', { name: 'All 2' })).toHaveAttribute('aria-pressed', 'true');
    await user.click(screen.getByRole('button', { name: 'Unread 1' }));
    expect(onRefresh).toHaveBeenNthCalledWith(2, { all: false });
    expect(screen.queryByText('Already read')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Unread 1' }));
    expect(onRefresh).toHaveBeenCalledTimes(2);
  });

  it('filters to unread notifications and supports marking all read', async () => {
    const user = userEvent.setup();
    const onReadAll = vi.fn();
    const read = { ...notification, id: 'read-thread', title: 'Already read', unread: false, added: true };
    render(<InboxPanel inbox={makeInbox({ rows: [notification, read] })} loading={false} pending={new Set()} onRefresh={vi.fn()} onRead={vi.fn()} onReadAll={onReadAll} onAddReview={vi.fn()} />);

    await user.click(screen.getByRole('button', { name: 'Unread 1' }));
    expect(screen.queryByText('Already read')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Mark all read' }));
    expect(onReadAll).not.toHaveBeenCalled();
    await user.click(screen.getByRole('button', { name: 'Confirm mark all read?' }));
    expect(onReadAll).toHaveBeenCalledTimes(1);
  });

  it('combines repository and unread filters, updates counts, and preserves repository across mode changes', async () => {
    const user = userEvent.setup();
    const orbitRead = { ...notification, id: 'orbit-read', title: 'Orbit read', unread: false, added: true };
    const zetaUnread = { ...notification, id: 'zeta-unread', repo: 'acme/zeta', title: 'Zeta unread' };
    const zetaRead = { ...notification, id: 'zeta-read', repo: 'acme/zeta', title: 'Zeta read', unread: false };
    render(<InboxPanel inbox={makeInbox({ rows: [zetaUnread, notification, zetaRead, orbitRead], all: true })} loading={false} pending={new Set()} onRefresh={vi.fn()} onRead={vi.fn()} onReadAll={vi.fn()} onAddReview={vi.fn()} />);

    const repositoryFilter = screen.getByRole('combobox', { name: 'Filter by repository' });
    expect(screen.getAllByRole('option').map((option) => option.textContent)).toEqual(['All repositories', 'acme/orbit', 'acme/zeta']);
    expect(screen.getByRole('button', { name: 'All 4' })).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByRole('button', { name: 'Unread 2' })).toHaveAttribute('aria-pressed', 'false');

    await user.selectOptions(repositoryFilter, 'acme/orbit');
    expect(screen.getByRole('button', { name: 'All 2' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Unread 1' })).toBeInTheDocument();
    expect(screen.getByText('Orbit read')).toBeInTheDocument();
    expect(screen.queryByText('Zeta unread')).not.toBeInTheDocument();
    expect(screen.queryByText('Zeta read')).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Unread 1' }));
    expect(repositoryFilter).toHaveValue('acme/orbit');
    expect(screen.getByText(notification.title)).toBeInTheDocument();
    expect(screen.queryByText('Orbit read')).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'All 2' }));
    expect(repositoryFilter).toHaveValue('acme/orbit');
    expect(screen.getByText('Orbit read')).toBeInTheDocument();
    expect(screen.queryByText('Zeta unread')).not.toBeInTheDocument();
  });

  it('keeps the repository selection after loading more and adds newly loaded repositories', async () => {
    const user = userEvent.setup();
    const onRefresh = vi.fn();
    const zeta = { ...notification, id: 'zeta-thread', repo: 'acme/zeta', title: 'Zeta notification' };
    const props = { loading: false, pending: new Set<string>(), onRefresh, onRead: vi.fn(), onReadAll: vi.fn(), onAddReview: vi.fn() };
    const { rerender } = render(<InboxPanel inbox={makeInbox({ rows: [notification], has_more: true })} {...props} />);

    expect(screen.getByText('Page 1')).toBeInTheDocument();
    await user.selectOptions(screen.getByRole('combobox', { name: 'Filter by repository' }), 'acme/orbit');
    await user.click(screen.getByRole('button', { name: 'Load more notifications' }));
    expect(onRefresh).toHaveBeenCalledWith({ more: true });

    rerender(<InboxPanel inbox={makeInbox({ rows: [notification, zeta], page: 2 })} {...props} />);
    expect(screen.getByRole('combobox', { name: 'Filter by repository' })).toHaveValue('acme/orbit');
    expect(screen.getByRole('option', { name: 'acme/zeta' })).toBeInTheDocument();
    expect(screen.getByText(notification.title)).toBeInTheDocument();
    expect(screen.queryByText('Zeta notification')).not.toBeInTheDocument();
    expect(screen.getByText('Page 2')).toBeInTheDocument();
  });

  it('falls back to all repositories when the selected repository disappears', async () => {
    const user = userEvent.setup();
    const zeta = { ...notification, id: 'zeta-thread', repo: 'acme/zeta', title: 'Zeta notification' };
    const props = { loading: false, pending: new Set<string>(), onRefresh: vi.fn(), onRead: vi.fn(), onReadAll: vi.fn(), onAddReview: vi.fn() };
    const { rerender } = render(<InboxPanel inbox={makeInbox({ rows: [notification] })} {...props} />);

    await user.selectOptions(screen.getByRole('combobox', { name: 'Filter by repository' }), 'acme/orbit');
    rerender(<InboxPanel inbox={makeInbox({ rows: [zeta] })} {...props} />);

    expect(screen.getByRole('combobox', { name: 'Filter by repository' })).toHaveValue('');
    expect(screen.queryByRole('option', { name: 'acme/orbit' })).not.toBeInTheDocument();
    expect(screen.getByText('Zeta notification')).toBeInTheDocument();
  });

  it('shows a repository-specific empty state when no unread rows match', async () => {
    const user = userEvent.setup();
    const read = { ...notification, id: 'read-thread', title: 'Already read', unread: false };
    render(<InboxPanel inbox={makeInbox({ rows: [read] })} loading={false} pending={new Set()} onRefresh={vi.fn()} onRead={vi.fn()} onReadAll={vi.fn()} onAddReview={vi.fn()} />);

    await user.selectOptions(screen.getByRole('combobox', { name: 'Filter by repository' }), 'acme/orbit');

    expect(screen.getByRole('heading', { name: 'No notifications in acme/orbit' })).toBeInTheDocument();
    expect(screen.getByText('There are no unread notifications for this repository.')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'All 1' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Unread 0' })).toBeInTheDocument();
  });
});
