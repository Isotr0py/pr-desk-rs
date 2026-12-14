import { act, renderHook, waitFor } from '@testing-library/react';
import { ApiClient } from '../lib/api';
import { deferred } from '../test/deferred';
import { makeBootstrap, makeDetail, makeInbox, makeRow } from '../test/fixtures';
import { useWorkbench } from './useWorkbench';

class MockEventsSocket {
  static instances: MockEventsSocket[] = [];
  readonly url: string;
  onopen: ((event: Event) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;

  constructor(url: string) {
    this.url = url;
    MockEventsSocket.instances.push(this);
  }

  close() {}

  message(event: { type: string; seq?: number; [key: string]: unknown }) {
    this.onmessage?.({ data: JSON.stringify(event) } as MessageEvent);
  }
}

function clientWithRows(rows = [makeRow()]) {
  const client = new ApiClient();
  vi.spyOn(client, 'bootstrap').mockResolvedValue(makeBootstrap());
  vi.spyOn(client, 'prs').mockResolvedValue(rows);
  vi.spyOn(client, 'inbox').mockResolvedValue(makeInbox());
  return client;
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
    await act(async () => nextBootstrap.resolve(makeBootstrap({ active_profile: 'next-profile' })));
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

  it('streams review logs and refreshes the final detail only on completion', async () => {
    const client = clientWithRows();
    const detailSpy = vi.spyOn(client, 'pr').mockResolvedValue(makeDetail());
    const { result } = renderHook(() => useWorkbench(client));
    await waitFor(() => expect(result.current.session).toBe('authenticated'));
    act(() => result.current.selectPr({ repo: 'acme/orbit', number: 42 }));
    await waitFor(() => expect(result.current.detail?.number).toBe(42));
    expect(detailSpy).toHaveBeenCalledTimes(1);

    const socket = MockEventsSocket.instances[0]!;
    act(() => socket.message({
      type: 'review_progress',
      repo: 'acme/orbit',
      number: 42,
      head_sha: 'head-1',
      status: 'running',
      text: 'OCR first',
      log: ['OCR first'],
    }));
    expect(result.current.detail?.review_progress).toBe('OCR first');
    expect(result.current.detail?.review_log).toEqual(['OCR first']);

    act(() => socket.message({
      type: 'review_progress',
      repo: 'acme/orbit',
      number: 42,
      head_sha: 'head-1',
      status: 'running',
      text: 'OCR second',
      log: ['OCR first', 'OCR second'],
    }));
    expect(result.current.detail?.review_progress).toBe('OCR second');
    expect(result.current.detail?.review_log).toEqual(['OCR first', 'OCR second']);
    expect(detailSpy).toHaveBeenCalledTimes(1);

    detailSpy.mockResolvedValue(makeDetail({ review_status: 'done' }));
    act(() => socket.message({
      type: 'review_done',
      repo: 'acme/orbit',
      number: 42,
      head_sha: 'head-1',
      status: 'done',
    }));
    await waitFor(() => expect(detailSpy).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(result.current.detail?.review_status).toBe('done'));
  });
});
