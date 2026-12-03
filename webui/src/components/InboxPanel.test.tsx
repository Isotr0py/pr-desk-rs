import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { ApiError, api } from '../lib/api';
import { makeDetail, makeInbox } from '../test/fixtures';
import type { InboxRow, PrDetail } from '../types';
import { InboxPanel } from './InboxPanel';

const notification: InboxRow = {
  id: '1',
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

function rowElement(row: InboxRow): HTMLElement {
  return screen.getByRole('row', { name: new RegExp(row.title.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')) });
}

function props(overrides: Record<string, unknown> = {}) {
  return {
    loading: false,
    pending: new Set<string>(),
    onRefresh: vi.fn(),
    onRead: vi.fn(),
    onReadAll: vi.fn(),
    onAddReview: vi.fn(),
    ...overrides,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe('InboxPanel', () => {
  it('invokes preview, read, read-all, review, refresh, and GitHub operations', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'pr').mockReturnValue(new Promise(() => undefined));
    const onRead = vi.fn();
    const onReadAll = vi.fn();
    const onAddReview = vi.fn();
    const onRefresh = vi.fn();
    render(<InboxPanel inbox={makeInbox({ rows: [notification] })} {...props({ onRefresh, onRead, onReadAll, onAddReview })} />);

    await user.click(rowElement(notification));
    expect(onRead).toHaveBeenCalledWith(notification);
    await user.click(screen.getByRole('button', { name: 'Add to review' }));
    await user.click(screen.getByRole('button', { name: `Mark ${notification.title} as read` }));
    await user.click(screen.getByRole('button', { name: 'Mark all read' }));
    expect(onReadAll).not.toHaveBeenCalled();
    await user.click(screen.getByRole('button', { name: 'Confirm mark all read?' }));
    await user.click(screen.getByRole('button', { name: 'Refresh notifications' }));

    expect(onAddReview).toHaveBeenCalledWith(notification);
    expect(onRead).toHaveBeenCalledTimes(2);
    expect(onReadAll).toHaveBeenCalledTimes(1);
    expect(onRefresh).toHaveBeenCalledWith({ all: false });
    expect(screen.getByRole('link', { name: 'Open on GitHub' })).toHaveAttribute('href', notification.url);
  });

  it('requests All and Unread modes from the server without redundant calls', async () => {
    const user = userEvent.setup();
    const onRefresh = vi.fn();
    const read = { ...notification, id: 'read-thread', title: 'Already read', unread: false, added: true };
    const currentProps = props({ onRefresh });
    const { rerender } = render(<InboxPanel inbox={makeInbox({ rows: [notification, read], all: false })} {...currentProps} />);

    expect(screen.getByRole('button', { name: 'Unread 1' })).toHaveAttribute('aria-pressed', 'true');
    expect(screen.queryByText('Already read')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'All 2' }));
    expect(onRefresh).toHaveBeenNthCalledWith(1, { all: true });
    expect(screen.getByText('Already read')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'All 2' }));
    expect(onRefresh).toHaveBeenCalledTimes(1);

    rerender(<InboxPanel inbox={makeInbox({ rows: [notification, read], all: true })} {...currentProps} />);
    expect(screen.getByRole('button', { name: 'All 2' })).toHaveAttribute('aria-pressed', 'true');
    await user.click(screen.getByRole('button', { name: 'Unread 1' }));
    expect(onRefresh).toHaveBeenNthCalledWith(2, { all: false });
    expect(screen.queryByText('Already read')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Unread 1' }));
    expect(onRefresh).toHaveBeenCalledTimes(2);
  });

  it('combines repository and unread filters and preserves repository across mode changes', async () => {
    const user = userEvent.setup();
    const orbitRead = { ...notification, id: 'orbit-read', title: 'Orbit read', unread: false, added: true };
    const zetaUnread = { ...notification, id: 'zeta-unread', repo: 'acme/zeta', title: 'Zeta unread' };
    const zetaRead = { ...notification, id: 'zeta-read', repo: 'acme/zeta', title: 'Zeta read', unread: false };
    render(<InboxPanel inbox={makeInbox({ rows: [zetaUnread, notification, zetaRead, orbitRead], all: true })} {...props()} />);

    const repositoryFilter = screen.getByRole('combobox', { name: 'Filter by repository' });
    expect(screen.getAllByRole('option').map((option) => option.textContent)).toEqual(['All repos', 'acme/zeta', 'acme/orbit']);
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
    const currentProps = props({ onRefresh });
    const { rerender } = render(<InboxPanel inbox={makeInbox({ rows: [notification], has_more: true })} {...currentProps} />);

    expect(screen.getByText('Page 1')).toBeInTheDocument();
    await user.selectOptions(screen.getByRole('combobox', { name: 'Filter by repository' }), 'acme/orbit');
    await user.click(screen.getByRole('button', { name: 'Load more' }));
    expect(onRefresh).toHaveBeenCalledWith({ more: true });

    rerender(<InboxPanel inbox={makeInbox({ rows: [notification, zeta], page: 2 })} {...currentProps} />);
    expect(screen.getByRole('combobox', { name: 'Filter by repository' })).toHaveValue('acme/orbit');
    expect(screen.getByRole('option', { name: 'acme/zeta' })).toBeInTheDocument();
    expect(screen.getByText(notification.title)).toBeInTheDocument();
    expect(screen.queryByText('Zeta notification')).not.toBeInTheDocument();
    expect(screen.getByText('Page 2')).toBeInTheDocument();
  });

  it('falls back to all repositories when the selected repository disappears', async () => {
    const user = userEvent.setup();
    const zeta = { ...notification, id: 'zeta-thread', repo: 'acme/zeta', title: 'Zeta notification' };
    const currentProps = props();
    const { rerender } = render(<InboxPanel inbox={makeInbox({ rows: [notification] })} {...currentProps} />);

    await user.selectOptions(screen.getByRole('combobox', { name: 'Filter by repository' }), 'acme/orbit');
    rerender(<InboxPanel inbox={makeInbox({ rows: [zeta] })} {...currentProps} />);

    expect(screen.getByRole('combobox', { name: 'Filter by repository' })).toHaveValue('');
    expect(screen.queryByRole('option', { name: 'acme/orbit' })).not.toBeInTheDocument();
    expect(screen.getByText('Zeta notification')).toBeInTheDocument();
  });

  it('opens a compact preview, marks the row read, and renders conversation entries', async () => {
    const user = userEvent.setup();
    const onRead = vi.fn();
    const pr = vi.spyOn(api, 'pr').mockResolvedValue(makeDetail({
      title: notification.title,
      convo: [{ kind: 'comment', author: 'octocat', time: '2026-12-01T11:00:00Z', text: 'The routing change looks good.' }],
    }));
    render(<InboxPanel inbox={makeInbox({ rows: [notification], all: true })} {...props({ onRead })} />);

    await user.click(rowElement(notification));
    expect(pr).toHaveBeenCalledWith({ repo: 'acme/orbit', number: 42 });
    expect(onRead).toHaveBeenCalledWith(notification);
    expect(await screen.findByText('The routing change looks good.')).toBeInTheDocument();
    expect(rowElement(notification)).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByRole('tab', { name: 'Conversation 1' })).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByRole('tab', { name: 'Files' })).toHaveAttribute('aria-selected', 'false');

    await user.click(screen.getByRole('button', { name: 'Close notification preview' }));
    expect(screen.queryByRole('complementary')).not.toBeInTheDocument();
    expect(rowElement(notification)).toHaveAttribute('aria-selected', 'false');
  });

  it('loads a file diff inside the Files tab', async () => {
    const user = userEvent.setup();
    const file = { path: 'src/router.ts', adds: 1, dels: 0 };
    vi.spyOn(api, 'pr').mockResolvedValue(makeDetail({ files: [file], has_diff: true, head_sha: 'head-1' }));
    const diff = vi.spyOn(api, 'diff').mockResolvedValue({
      path: file.path,
      offset: 0,
      limit: 500,
      total: 1,
      head_sha: 'head-1',
      lines: [{ kind: 'add', text: '+ routeNotification();', number: 1 }],
    });
    render(<InboxPanel inbox={makeInbox({ rows: [{ ...notification, added: true }], all: true })} {...props()} />);

    await user.click(rowElement(notification));
    await user.click(screen.getByRole('tab', { name: /^Files/ }));
    const fileButton = await screen.findByRole('button', { name: /src\/router\.ts/ });
    await user.click(fileButton);

    expect(fileButton).toHaveAttribute('aria-expanded', 'true');
    expect(await screen.findByText('+ routeNotification();')).toBeInTheDocument();
    expect(diff).toHaveBeenCalledWith(expect.objectContaining({ repo: 'acme/orbit', number: 42 }), 0, 0, 500);
  });

  it('explains when an unqueued pull request cannot be previewed and keeps the add action available', async () => {
    const user = userEvent.setup();
    const onAddReview = vi.fn();
    vi.spyOn(api, 'pr').mockRejectedValue(new ApiError(404, 'pull request not found'));
    render(<InboxPanel inbox={makeInbox({ rows: [{ ...notification, unread: false }], all: true })} {...props({ onAddReview })} />);

    await user.click(rowElement(notification));
    expect(await screen.findByRole('alert')).toHaveTextContent('not in the review queue yet');
    expect(screen.queryByText('Comments and activity will appear here.')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Add to review' }));
    expect(onAddReview).toHaveBeenCalledWith({ ...notification, unread: false });
  });

  it('discards a previous notification response after rapid selection changes', async () => {
    const user = userEvent.setup();
    const first = deferred<PrDetail>();
    const second = deferred<PrDetail>();
    const other = { ...notification, id: '2', repo: 'acme/zeta', number: 7, title: 'Second notification', url: 'https://github.com/acme/zeta/pull/7', unread: false, added: true };
    vi.spyOn(api, 'pr').mockImplementation((key) => key.repo === 'acme/orbit' ? first.promise : second.promise);
    render(<InboxPanel inbox={makeInbox({ rows: [{ ...notification, unread: false, added: true }, other], all: true })} {...props()} />);

    await user.click(rowElement(notification));
    await user.click(rowElement(other));
    await act(async () => {
      first.resolve(makeDetail({ convo: [{ kind: 'comment', author: 'old', time: '', text: 'Stale response' }] }));
      await first.promise;
    });
    expect(screen.queryByText('Stale response')).not.toBeInTheDocument();

    await act(async () => {
      second.resolve(makeDetail({ repo: 'acme/zeta', number: 7, title: other.title, convo: [{ kind: 'comment', author: 'new', time: '', text: 'Current response' }] }));
      await second.promise;
    });
    expect(await screen.findByText('Current response')).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: other.title })).toBeInTheDocument();
  });

  it('shows initial and pagination loading states without replacing loaded rows', async () => {
    const currentProps = props();
    const { rerender } = render(<InboxPanel inbox={null} {...currentProps} loading={true} />);
    expect(screen.getByRole('status')).toHaveTextContent('Loading notifications…');

    rerender(<InboxPanel inbox={makeInbox({ rows: [notification], has_more: true, loading: true })} {...currentProps} loading={false} />);
    expect(screen.getByText(notification.title)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Loading…' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Refresh notifications' })).toBeDisabled();

    rerender(<InboxPanel inbox={makeInbox({ rows: [notification], has_more: true })} {...currentProps} loading={true} />);
    await waitFor(() => expect(screen.getByRole('button', { name: 'Loading…' })).toBeDisabled());
    expect(screen.getByText(notification.title)).toBeInTheDocument();
  });
});
