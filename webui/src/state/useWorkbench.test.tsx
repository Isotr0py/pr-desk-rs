import { act, renderHook, waitFor } from '@testing-library/react';
import { ApiClient, ApiError } from '../lib/api';
import { makeBootstrap, makeDetail, makeInbox, makeRichReview, makeRow } from '../test/fixtures';
import { useWorkbench } from './useWorkbench';
import { loadingView, readyView } from './viewState';
import type { InboxRow, NotificationPreview, ReviewInteractionRequest, ReviewMessage, ServerEvent } from '../types';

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
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolver, rejecter) => {
    resolve = resolver;
    reject = rejecter;
  });
  return { promise, resolve, reject };
}

function clientWithRows(rows = [makeRow()]) {
  const client = new ApiClient();
  vi.spyOn(client, 'bootstrap').mockResolvedValue(makeBootstrap());
  vi.spyOn(client, 'prs').mockResolvedValue(rows);
  vi.spyOn(client, 'inbox').mockResolvedValue(makeInbox());
  vi.spyOn(client, 'reviewRun').mockResolvedValue({ run: null, report: null, activity: [], messages: [], stale: false, read_only: false });
  vi.spyOn(client, 'reviewMessages').mockResolvedValue([]);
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

describe('workbench review interactions', () => {
  const key = { repo: 'acme/orbit', number: 42 };

  function serverMessage(request: ReviewInteractionRequest): ReviewMessage {
    const timestamp = '2026-12-01T12:00:00Z';
    return {
      id: 7,
      run_id: null,
      repo: key.repo,
      number: key.number,
      client_id: request.client_id,
      role: 'user',
      content: request.text,
      anchor: request.anchor,
      status: 'queued',
      draft: { request: { ...request, repo: key.repo, number: key.number } },
      response: null,
      error: null,
      created_at: timestamp,
      updated_at: timestamp,
    };
  }

  it('submits requirements, reloads authoritative messages, and isolates drafts by PR', async () => {
    const client = clientWithRows();
    vi.spyOn(client, 'pr').mockResolvedValue(makeDetail());
    const interaction = vi.spyOn(client, 'reviewInteraction').mockImplementation(async (_key, _request) => ({ accepted: true, idempotent: false, run_id: null, message_id: 7, status: 'queued' }));
    vi.spyOn(client, 'reviewMessages').mockImplementation(async () => interaction.mock.calls[0] ? [serverMessage(interaction.mock.calls[0][1])] : []);
    const { result } = renderHook(() => useWorkbench(client));
    act(() => result.current.selectPr(key));
    await waitFor(() => expect(result.current.detail?.repo).toBe(key.repo));
    const otherKey = { repo: 'acme/other', number: 9 };
    act(() => {
      result.current.updateReviewDraft(key, null, { text: '  Focus on auth  ', anchor: { hunk_id: 'h0001' } });
      result.current.updateReviewDraft(otherKey, null, { text: 'Other PR draft', anchor: {} });
      result.current.updateReviewDraft(key, null, { text: 'Old head draft', anchor: {} }, 'head-old');
    });
    const draft = result.current.reviewDraft(key, null);

    let accepted = false;
    await act(async () => { accepted = await result.current.sendReviewInteraction(key, null, draft); });

    expect(accepted).toBe(true);
    expect(interaction).toHaveBeenCalledOnce();
    expect(interaction.mock.calls[0]![1]).toMatchObject({ text: 'Focus on auth', anchor: { hunk_id: 'h0001' }, retry: false });
    expect(interaction.mock.calls[0]![1].client_id).toMatch(/^web-/);
    expect(result.current.detail?.review.discussion?.map((message) => message.content)).toEqual(['Focus on auth']);
    expect(result.current.reviewDraft(key, null)).toEqual({ text: '', anchor: {} });
    expect(result.current.reviewDraft(otherKey, null).text).toBe('Other PR draft');
    expect(result.current.reviewDraft(key, null, 'head-old').text).toBe('Old head draft');
    expect(result.current.reviewDraft(key, null, 'head-new')).toEqual({ text: '', anchor: {} });
    expect(result.current.reviewDraft(key, 'another-run', 'head-old')).toEqual({ text: '', anchor: {} });
    expect(result.current.pending.has('review-interaction-acme/orbit#42')).toBe(false);
  });

  it('preserves a failed draft and retries with the same client identity', async () => {
    const client = clientWithRows();
    vi.spyOn(client, 'pr').mockResolvedValue(makeDetail());
    const interaction = vi.spyOn(client, 'reviewInteraction')
      .mockRejectedValueOnce(new Error('Network offline'))
      .mockImplementation(async (_key, _request) => ({ accepted: true, idempotent: false, run_id: null, message_id: 7, status: 'queued' }));
    vi.spyOn(client, 'reviewMessages').mockImplementation(async () => interaction.mock.calls.length > 1 ? [serverMessage(interaction.mock.calls[1]![1])] : []);
    const { result } = renderHook(() => useWorkbench(client));
    act(() => result.current.selectPr(key));
    await waitFor(() => expect(result.current.detail?.repo).toBe(key.repo));

    let accepted = true;
    await act(async () => { accepted = await result.current.sendReviewInteraction(key, null, { text: 'Retry this requirement', anchor: {} }); });
    expect(accepted).toBe(false);
    expect(result.current.reviewError).toContain('draft is preserved');
    expect(result.current.reviewDraft(key, null).text).toBe('Retry this requirement');
    expect(result.current.detail?.review.discussion?.[0]?.status).toBe('failed');
    const failed = result.current.detail!.review.discussion![0]!;

    await act(async () => { accepted = await result.current.retryReviewInteraction(key, failed); });
    expect(accepted).toBe(true);
    expect(interaction.mock.calls[1]![1]).toEqual({ ...interaction.mock.calls[0]![1], retry: true });
    expect(result.current.reviewDraft(key, null)).toEqual({ text: '', anchor: {} });
  });

  it('rejects rerun and discussion actions while outer running outranks an old complete run', async () => {
    const previous = makeRichReview({ stale: false, read_only: false, discussion: [] });
    const run = { ...previous.run!, status: 'complete', phase: 'complete' };
    const review = { ...previous, run };
    const client = clientWithRows();
    vi.spyOn(client, 'pr').mockResolvedValue(makeDetail({ review, review_status: 'running', review_progress: 'Replacement review', head_sha: 'head-old' }));
    vi.spyOn(client, 'reviewRun').mockResolvedValue({ run, report: previous.report!, activity: previous.activity!, messages: [], stale: false, read_only: false });
    const rerun = vi.spyOn(client, 'reviewPr').mockResolvedValue(202);
    const interaction = vi.spyOn(client, 'reviewInteraction').mockResolvedValue({ accepted: true, idempotent: false, run_id: run.id, message_id: 8, status: 'queued' });
    const { result } = renderHook(() => useWorkbench(client));
    act(() => result.current.selectPr(key));
    await waitFor(() => expect(result.current.detail?.review.run?.id).toBe(run.id));

    let rerunAccepted = true;
    let interactionAccepted = true;
    await act(async () => {
      rerunAccepted = await result.current.reviewPr(key);
      interactionAccepted = await result.current.sendReviewInteraction(key, run.id, { text: 'Duplicate feedback', anchor: {} }, false, 'head-old');
    });

    expect(rerunAccepted).toBe(false);
    expect(interactionAccepted).toBe(false);
    expect(rerun).not.toHaveBeenCalled();
    expect(interaction).not.toHaveBeenCalled();
  });

  it('isolates async review errors by PR and run, including A to B selection changes', async () => {
    const otherKey = { repo: 'acme/other', number: 9 };
    let aDetail = makeDetail();
    const client = clientWithRows([makeRow(), makeRow({ repo: otherKey.repo, number: otherKey.number })]);
    vi.spyOn(client, 'pr').mockImplementation((key) => Promise.resolve(key.repo === otherKey.repo ? makeDetail({ repo: otherKey.repo, number: otherKey.number }) : aDetail));
    const failure = deferred<Awaited<ReturnType<ApiClient['reviewInteraction']>>>();
    vi.spyOn(client, 'reviewInteraction').mockReturnValue(failure.promise);
    const { result } = renderHook(() => useWorkbench(client));
    act(() => result.current.selectPr(key));
    await waitFor(() => expect(result.current.detail?.repo).toBe(key.repo));
    let sent!: Promise<boolean>;
    act(() => { sent = result.current.sendReviewInteraction(key, null, { text: 'A requirements', anchor: {} }); });
    act(() => result.current.selectPr(otherKey));
    await waitFor(() => expect(result.current.detail?.repo).toBe(otherKey.repo));

    await act(async () => {
      failure.reject(new Error('A network failed'));
      expect(await sent).toBe(false);
    });
    expect(result.current.reviewError).toBeNull();

    const reload = deferred<Awaited<ReturnType<ApiClient['reviewRun']>>>();
    vi.spyOn(client, 'reviewRun').mockReturnValue(reload.promise);
    act(() => result.current.selectPr(key));
    await waitFor(() => expect(result.current.detail?.repo).toBe(key.repo));
    expect(result.current.reviewError).toContain('A network failed');

    const rich = makeRichReview({ stale: false, read_only: false });
    aDetail = makeDetail({ review: { ...rich, run: { ...rich.run!, status: 'complete' } }, head_sha: 'head-1' });
    act(() => result.current.selectPr(otherKey));
    await waitFor(() => expect(result.current.detail?.repo).toBe(otherKey.repo));
    act(() => result.current.selectPr(key));
    await waitFor(() => expect(result.current.detail?.review.run?.id).toBe(rich.run!.id));
    expect(result.current.reviewError).toBeNull();

    await act(async () => reload.resolve({ run: rich.run!, report: rich.report!, activity: rich.activity!, messages: [], stale: false, read_only: false }));
    expect(result.current.reviewError).toBeNull();
  });

  it('ignores a late old-run progress event and reloads the current run instead', async () => {
    const rich = makeRichReview({ stale: false, read_only: false });
    const currentRun = { ...rich.run!, id: 'run-new', repo: key.repo, status: 'running', phase: 'wave_1' };
    const review = { ...rich, run: currentRun };
    const client = clientWithRows();
    vi.spyOn(client, 'pr').mockResolvedValue(makeDetail({ review, review_status: 'running', review_progress: 'Current progress', head_sha: 'head-old' }));
    const loadRun = vi.spyOn(client, 'reviewRun').mockResolvedValue({ run: currentRun, report: rich.report!, activity: rich.activity!, messages: [], stale: false, read_only: false });
    const { result } = renderHook(() => useWorkbench(client));
    act(() => result.current.selectPr(key));
    await waitFor(() => expect(result.current.detail?.review.run?.id).toBe('run-new'));
    await waitFor(() => expect(loadRun).toHaveBeenCalled());

    const socket = MockEventsSocket.instances[0]!;
    act(() => socket.message({ type: 'review_run_progress', repo: key.repo, number: key.number, run_id: 'run-old', head_sha: 'head-old', status: 'failed', phase: 'failed', text: 'Late old failure', seq: 1 }));

    await waitFor(() => expect(loadRun.mock.calls.length).toBeGreaterThanOrEqual(2));
    expect(result.current.detail?.review.run).toMatchObject({ id: 'run-new', status: 'running', phase: 'wave_1' });
    expect(result.current.detail?.review_progress).toBe('Current progress');
    expect(result.current.detail?.review.report?.findings[0]?.title).toBe('Invalidation can race a refresh');
  });
});
