import { act, renderHook, waitFor } from '@testing-library/react';
import { ApiClient, ApiError } from '../lib/api';
import { makeBootstrap, makeDetail, makeInbox, makeRow } from '../test/fixtures';
import { useWorkbench } from './useWorkbench';
import { loadingView, readyView } from './viewState';
import type { InboxRow, NotificationPreview, ServerEvent } from '../types';

class MockEventsSocket {
  static instances: MockEventsSocket[] = [];
  readonly url: string;
  readyState = 0;
  binaryType = 'blob';
  onopen: ((event: Event) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;

  constructor(url: string) {
    this.url = url;
    MockEventsSocket.instances.push(this);
  }

  send() {}
  close() {
    this.readyState = 3;
  }

  message(event: ServerEvent) {
    this.onmessage?.({ data: JSON.stringify(event) } as MessageEvent);
  }
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((resolver) => {
    resolve = resolver;
  });
  return { promise, resolve };
}

function clientWithRows(rows = [makeRow()]) {
  const client = new ApiClient();
  vi.spyOn(client, 'bootstrap').mockResolvedValue(makeBootstrap());
  vi.spyOn(client, 'prs').mockResolvedValue(rows);
  vi.spyOn(client, 'inbox').mockResolvedValue(makeInbox());
  return client;
}

function makeNotificationPreview(overrides: Partial<NotificationPreview> = {}): NotificationPreview {
  return {
    thread_id: '123',
    repo: 'acme/orbit',
    number: 42,
    kind: 'PullRequest',
    title: 'Preview',
    url: 'https://github.com/acme/orbit/pull/42',
    state: 'open',
    added: false,
    view: readyView(true),
    conversation: { state: readyView(true), data: [{ kind: 'comment', author: 'octocat', time: '1h', text: 'Ready' }] },
    files: { state: readyView(false), data: [] },
    diff: { state: readyView(false), data: [] },
    ...overrides,
  };
}

beforeEach(() => {
  MockEventsSocket.instances = [];
  vi.stubGlobal('WebSocket', MockEventsSocket);
});

describe('workbench selection consistency', () => {
  it('ignores a late detail response after the selected PR identity changes', async () => {
    const first = deferred<ReturnType<typeof makeDetail>>();
    const second = deferred<ReturnType<typeof makeDetail>>();
    const client = clientWithRows();
    vi.spyOn(client, 'pr').mockImplementation((key) => key.number === 42 ? first.promise : second.promise);
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.session).toBe('authenticated'));

    act(() => result.current.selectPr({ repo: 'acme/orbit', number: 42 }));
    act(() => result.current.selectPr({ repo: 'acme/orbit', number: 99 }));
    await act(async () => second.resolve(makeDetail({ number: 99, title: 'Current selection', head_sha: 'head-2' })));
    await waitFor(() => expect(result.current.detail?.number).toBe(99));
    await act(async () => first.resolve(makeDetail({ title: 'Late stale selection' })));

    expect(result.current.detail?.number).toBe(99);
    expect(result.current.detail?.title).toBe('Current selection');
  });

  it('rejects detail data whose head_sha is older than the selected row', async () => {
    const client = clientWithRows([makeRow({ head_sha: 'new-head' })]);
    vi.spyOn(client, 'pr').mockResolvedValue(makeDetail({ head_sha: 'old-head' }));
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.session).toBe('authenticated'));

    act(() => result.current.selectPr({ repo: 'acme/orbit', number: 42 }));

    await waitFor(() => expect(result.current.detailError).toContain('changed while loading'));
    expect(result.current.detail).toBeNull();
  });

  it('allows only the newest bootstrap, rows, and inbox responses to commit', async () => {
    const client = clientWithRows([makeRow({ title: 'Initial rows', head_sha: 'initial-head' })]);
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Initial rows'));
    await waitFor(() => expect(result.current.inboxLoading).toBe(false));

    const oldBootstrap = deferred<ReturnType<typeof makeBootstrap>>();
    const newBootstrap = deferred<ReturnType<typeof makeBootstrap>>();
    const oldRows = deferred<Array<ReturnType<typeof makeRow>>>();
    const newRows = deferred<Array<ReturnType<typeof makeRow>>>();
    const oldInbox = deferred<ReturnType<typeof makeInbox>>();
    const newInbox = deferred<ReturnType<typeof makeInbox>>();
    vi.spyOn(client, 'bootstrap').mockReset()
      .mockImplementationOnce(() => oldBootstrap.promise)
      .mockImplementationOnce(() => newBootstrap.promise);
    vi.spyOn(client, 'prs').mockReset()
      .mockImplementationOnce(() => oldRows.promise)
      .mockImplementationOnce(() => newRows.promise);
    vi.spyOn(client, 'inbox').mockReset()
      .mockImplementationOnce(() => oldInbox.promise)
      .mockImplementationOnce(() => newInbox.promise);

    const older: Array<Promise<unknown>> = [];
    const newer: Array<Promise<unknown>> = [];
    act(() => {
      older.push(result.current.loadBootstrap(), result.current.loadRows(), result.current.loadInbox());
      newer.push(result.current.loadBootstrap(), result.current.loadRows(), result.current.loadInbox());
    });

    await act(async () => {
      newBootstrap.resolve(makeBootstrap({ active_profile: 'new-profile' }));
      newRows.resolve([makeRow({ title: 'New rows', head_sha: 'new-head' })]);
      newInbox.resolve(makeInbox({ page: 8 }));
      await Promise.all(newer);
    });

    expect(result.current.bootstrap?.active_profile).toBe('new-profile');
    expect(result.current.rows[0]?.title).toBe('New rows');
    expect(result.current.inbox?.page).toBe(8);
    expect(result.current.rowsLoading).toBe(false);
    expect(result.current.inboxLoading).toBe(false);

    await act(async () => {
      oldBootstrap.resolve(makeBootstrap({ active_profile: 'old-profile' }));
      oldRows.resolve([makeRow({ title: 'Old rows', head_sha: 'old-head' })]);
      oldInbox.resolve(makeInbox({ page: 3 }));
      await Promise.all(older);
    });

    expect(result.current.bootstrap?.active_profile).toBe('new-profile');
    expect(result.current.rows[0]?.title).toBe('New rows');
    expect(result.current.inbox?.page).toBe(8);
    expect(result.current.rowsLoading).toBe(false);
    expect(result.current.inboxLoading).toBe(false);

    vi.spyOn(client, 'pr').mockResolvedValue(makeDetail({ head_sha: 'old-head' }));
    act(() => result.current.selectPr({ repo: 'acme/orbit', number: 42 }));
    await waitFor(() => expect(result.current.detailError).toContain('changed while loading'));
    expect(result.current.detail).toBeNull();
  });

  it('invalidates selection and pending detail on profile_changed before refreshing resources', async () => {
    const pendingDetail = deferred<ReturnType<typeof makeDetail>>();
    const client = clientWithRows([makeRow({ title: 'Old profile row' })]);
    vi.spyOn(client, 'pr').mockReturnValue(pendingDetail.promise);
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Old profile row'));
    act(() => result.current.selectPr({ repo: 'acme/orbit', number: 42 }));
    expect(result.current.detailLoading).toBe(true);

    const nextBootstrap = deferred<ReturnType<typeof makeBootstrap>>();
    vi.spyOn(client, 'bootstrap').mockReturnValue(nextBootstrap.promise);
    vi.spyOn(client, 'prs').mockResolvedValue([makeRow({ title: 'Next profile row', head_sha: 'next-head' })]);
    vi.spyOn(client, 'inbox').mockResolvedValue(makeInbox({ page: 4 }));
    const socket = MockEventsSocket.instances[0]!;
    act(() => socket.message({ type: 'profile_changed', seq: 1 }));

    expect(result.current.profileRevision).toBe(1);
    expect(result.current.selected).toBeNull();
    expect(result.current.detail).toBeNull();
    expect(result.current.detailError).toBeNull();
    expect(result.current.detailLoading).toBe(false);
    await act(async () => nextBootstrap.resolve(makeBootstrap({ active_profile: 'next-profile', generation: undefined })));
    await waitFor(() => expect(result.current.bootstrap?.active_profile).toBe('next-profile'));
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Next profile row'));
    expect(result.current.inbox?.page).toBe(4);

    await act(async () => pendingDetail.resolve(makeDetail({ title: 'Old profile detail', head_sha: 'head-1' })));
    expect(result.current.selected).toBeNull();
    expect(result.current.detail).toBeNull();
    expect(result.current.detailLoading).toBe(false);
    expect(result.current.profileRevision).toBe(1);
  });

  it('detects a missed profile change during resync and rejects pending old-profile detail', async () => {
    const pendingDetail = deferred<ReturnType<typeof makeDetail>>();
    const client = clientWithRows([makeRow({ title: 'Old profile row' })]);
    const detailSpy = vi.spyOn(client, 'pr').mockReturnValue(pendingDetail.promise);
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Old profile row'));
    act(() => result.current.selectPr({ repo: 'acme/orbit', number: 42 }));
    expect(result.current.detailLoading).toBe(true);

    const nextBootstrap = deferred<ReturnType<typeof makeBootstrap>>();
    vi.spyOn(client, 'bootstrap').mockReturnValue(nextBootstrap.promise);
    vi.spyOn(client, 'prs').mockResolvedValue([makeRow({ title: 'Restarted profile row', head_sha: 'restart-head' })]);
    vi.spyOn(client, 'inbox').mockResolvedValue(makeInbox({ page: 6 }));
    const socket = MockEventsSocket.instances[0]!;
    act(() => socket.message({ type: 'resync', seq: 1 }));
    expect(result.current.profileRevision).toBe(0);

    await act(async () => nextBootstrap.resolve(makeBootstrap({ active_profile: 'restart-profile' })));
    await waitFor(() => expect(result.current.bootstrap?.active_profile).toBe('restart-profile'));
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Restarted profile row'));

    expect(result.current.profileRevision).toBe(1);
    expect(result.current.selected).toBeNull();
    expect(result.current.detail).toBeNull();
    expect(result.current.detailError).toBeNull();
    expect(result.current.detailLoading).toBe(false);
    expect(result.current.inbox?.page).toBe(6);
    expect(detailSpy).toHaveBeenCalledTimes(1);

    await act(async () => pendingDetail.resolve(makeDetail({ title: 'Stale old-profile detail', head_sha: 'head-1' })));
    expect(result.current.detail).toBeNull();
    expect(result.current.selected).toBeNull();
    expect(result.current.profileRevision).toBe(1);
  });
});

describe('workbench operation and preview epochs', () => {
  it('does not commit an old-generation patch or clear the new pending token across A to B to A', async () => {
    const client = clientWithRows([makeRow({ title: 'Old profile row', pinned: false })]);
    const first = deferred<{ ok: true }>();
    const second = deferred<{ ok: true }>();
    const patch = vi.spyOn(client, 'patchPr').mockImplementationOnce(() => first.promise).mockImplementationOnce(() => second.promise);
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Old profile row'));

    let oldOperation!: Promise<boolean>;
    act(() => {
      oldOperation = result.current.updatePr({ repo: 'acme/orbit', number: 42 }, { pinned: true });
    });
    expect(result.current.pending.has('patch-acme/orbit#42')).toBe(true);

    const nextBootstrap = deferred<ReturnType<typeof makeBootstrap>>();
    vi.spyOn(client, 'bootstrap').mockReturnValue(nextBootstrap.promise);
    vi.spyOn(client, 'prs').mockResolvedValue([makeRow({ title: 'Next profile row', pinned: false })]);
    const socket = MockEventsSocket.instances[0]!;
    act(() => socket.message({ type: 'profile_changed', seq: 1 }));
    await act(async () => nextBootstrap.resolve(makeBootstrap({ active_profile: 'next-profile', generation: undefined })));
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Next profile row'));

    const returnedBootstrap = deferred<ReturnType<typeof makeBootstrap>>();
    vi.spyOn(client, 'bootstrap').mockReturnValue(returnedBootstrap.promise);
    vi.spyOn(client, 'prs').mockResolvedValue([makeRow({ title: 'Returned profile row', pinned: false })]);
    act(() => socket.message({ type: 'profile_changed', seq: 2 }));
    await act(async () => returnedBootstrap.resolve(makeBootstrap({ generation: undefined })));
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Returned profile row'));
    expect(result.current.bootstrap?.active_profile).toBe('default');

    let newOperation!: Promise<boolean>;
    act(() => {
      newOperation = result.current.updatePr({ repo: 'acme/orbit', number: 42 }, { pinned: true });
    });
    expect(result.current.pending.has('patch-acme/orbit#42')).toBe(true);

    await act(async () => {
      first.resolve({ ok: true });
      expect(await oldOperation).toBe(false);
    });
    expect(result.current.pending.has('patch-acme/orbit#42')).toBe(true);
    expect(result.current.rows[0]?.pinned).toBe(false);
    expect(result.current.toasts).toHaveLength(0);

    await act(async () => {
      second.resolve({ ok: true });
      expect(await newOperation).toBe(true);
    });
    expect(result.current.pending.has('patch-acme/orbit#42')).toBe(false);
    expect(patch).toHaveBeenLastCalledWith({ repo: 'acme/orbit', number: 42 }, { pinned: true }, 'default', 3);
    expect(result.current.toasts.map((toast) => toast.title)).toEqual(['Pull request updated']);
  });

  it('requests a preview once and uses GET for later preview events', async () => {
    const client = clientWithRows();
    const loading = makeNotificationPreview({
      view: loadingView(false),
      conversation: { state: loadingView(false), data: null },
      files: { state: loadingView(false), data: null },
      diff: { state: loadingView(false), data: null },
    });
    const ready = makeNotificationPreview();
    const request = vi.spyOn(client, 'requestNotificationPreview').mockResolvedValue(loading);
    const get = vi.spyOn(client, 'notificationPreview').mockResolvedValue(ready);
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.session).toBe('authenticated'));
    const row: InboxRow = {
      id: '123',
      repo: 'acme/orbit',
      number: 42,
      title: 'Preview',
      state: 'open',
      kind: 'PullRequest',
      reason: 'review_requested',
      updated_at: '2026-12-01T10:00:00Z',
      unread: false,
      url: 'https://github.com/acme/orbit/pull/42',
      added: false,
    };

    act(() => result.current.selectInboxPreview(row));
    await waitFor(() => expect(result.current.previewDetail?.thread_id).toBe('123'));
    expect(request).toHaveBeenCalledTimes(1);
    expect(get).not.toHaveBeenCalled();

    const socket = MockEventsSocket.instances[0]!;
    act(() => socket.message({ type: 'notification_preview_changed', repo: 'acme/orbit', number: 42, seq: 1 }));
    await waitFor(() => expect(result.current.previewDetail?.conversation.data?.length).toBe(1));
    expect(get).toHaveBeenCalledTimes(1);
    expect(request).toHaveBeenCalledTimes(1);
    expect(result.current.previewError).toBeNull();
  });

  it('chunks large batch mutations at 100 keys with one initiating profile', async () => {
    const client = clientWithRows();
    const patch = vi.spyOn(client, 'patchPrs').mockResolvedValue({});
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.session).toBe('authenticated'));
    const keys = Array.from({ length: 205 }, (_, index) => ({ repo: 'acme/orbit', number: index + 1 }));

    let updated = false;
    await act(async () => {
      updated = await result.current.batchUpdate(keys, { status: 'reviewed' });
    });

    expect(updated).toBe(true);
    expect(patch.mock.calls.map((call) => call[0].length)).toEqual([100, 100, 5]);
    expect(patch.mock.calls.map((call) => call[1])).toEqual([{ status: 'reviewed' }, { status: 'reviewed' }, { status: 'reviewed' }]);
    expect(patch.mock.calls.map((call) => call[2])).toEqual(['default', 'default', 'default']);
    expect(patch.mock.calls.map((call) => call[3])).toEqual([1, 1, 1]);
    expect(result.current.pending.has('batch')).toBe(false);
  });

  it('chunks copyToProfile at 100 keys with the same profile and generation', async () => {
    const client = clientWithRows();
    const copy = vi.spyOn(client, 'copyPrsToProfile').mockResolvedValue(202);
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.session).toBe('authenticated'));
    const keys = Array.from({ length: 205 }, (_, index) => ({ repo: 'acme/orbit', number: index + 1 }));

    let copied = false;
    await act(async () => {
      copied = await result.current.copyToProfile(keys, 'backup');
    });

    expect(copied).toBe(true);
    expect(copy.mock.calls.map((call) => call[0].length)).toEqual([100, 100, 5]);
    expect(copy.mock.calls.map((call) => call[2])).toEqual(['default', 'default', 'default']);
    expect(copy.mock.calls.map((call) => call[3])).toEqual([1, 1, 1]);
  });

  it('chunks deletePrs at 100 keys and aggregates deleted counts', async () => {
    const client = clientWithRows();
    const remove = vi.spyOn(client, 'deletePrs').mockImplementation(async (keys) => ({ deleted: keys.length }));
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.session).toBe('authenticated'));
    const keys = Array.from({ length: 205 }, (_, index) => ({ repo: 'acme/orbit', number: index + 1 }));

    let deleted = false;
    await act(async () => {
      deleted = await result.current.deletePrs(keys);
    });

    expect(deleted).toBe(true);
    expect(remove.mock.calls.map((call) => call[0].length)).toEqual([100, 100, 5]);
    expect(remove.mock.calls.map((call) => call[1])).toEqual(['default', 'default', 'default']);
    expect(remove.mock.calls.map((call) => call[2])).toEqual([1, 1, 1]);
    expect(result.current.toasts.map((toast) => toast.title)).toEqual(['Deleted 205 pull requests']);
  });

  it('resynchronizes a server profile mismatch without an optimistic commit or error toast', async () => {
    const client = clientWithRows([makeRow({ title: 'Local stale row' })]);
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Local stale row'));
    vi.spyOn(client, 'patchPr').mockRejectedValue(new ApiError(409, 'active profile changed; retry the mutation', { code: 'profile_mismatch' }));
    vi.spyOn(client, 'bootstrap').mockResolvedValue(makeBootstrap({ active_profile: 'server-profile', generation: 2 }));
    vi.spyOn(client, 'prs').mockResolvedValue([makeRow({ title: 'Authoritative server row' })]);

    let updated = true;
    await act(async () => {
      updated = await result.current.updatePr({ repo: 'acme/orbit', number: 42 }, { pinned: true });
    });

    expect(updated).toBe(false);
    await waitFor(() => expect(result.current.rows[0]?.title).toBe('Authoritative server row'));
    expect(result.current.rows[0]?.pinned).toBe(false);
    expect(result.current.toasts).toHaveLength(0);
    expect(result.current.pending.has('patch-acme/orbit#42')).toBe(false);
  });
});
