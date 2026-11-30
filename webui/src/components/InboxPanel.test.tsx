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
    expect(screen.getByRole('link', { name: notification.title })).toHaveAttribute('href', notification.url);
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
    expect(onReadAll).toHaveBeenCalledTimes(1);
  });
});
