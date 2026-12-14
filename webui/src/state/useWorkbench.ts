import { useCallback, useEffect, useRef, useState } from 'react';
import { api } from '../lib/api';
import type { ApiClient } from '../lib/api';
import { ApiError } from '../lib/api';
import { EventsClient } from '../lib/events';
import type { ConnectionStatus } from '../lib/events';
import { prId, samePr } from '../lib/utils';
import type {
  Bootstrap,
  InboxPage,
  InboxRow,
  PrChanges,
  PrDetail,
  PrKey,
  PrRow,
  ServerEvent,
  ToastMessage,
} from '../types';

export type SessionState = 'loading' | 'authenticated' | 'unauthenticated';

interface DetailState {
  key: PrKey;
  data: PrDetail;
}

function messageFor(error: unknown): string {
  return error instanceof Error ? error.message : 'An unexpected error occurred.';
}

export function useWorkbench(client: ApiClient = api) {
  const [session, setSession] = useState<SessionState>('loading');
  const [loginError, setLoginError] = useState<string | null>(null);
  const [bootstrap, setBootstrap] = useState<Bootstrap | null>(null);
  const [rows, setRows] = useState<PrRow[]>([]);
  const [rowsLoading, setRowsLoading] = useState(true);
  const [inbox, setInbox] = useState<InboxPage | null>(null);
  const [inboxLoading, setInboxLoading] = useState(true);
  const [selected, setSelected] = useState<PrKey | null>(null);
  const [detail, setDetail] = useState<DetailState | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [pending, setPending] = useState<Set<string>>(new Set());
  const [connection, setConnection] = useState<ConnectionStatus>('closed');
  const [toasts, setToasts] = useState<ToastMessage[]>([]);
  const [profileRevision, setProfileRevision] = useState(0);

  const selectedRef = useRef<PrKey | null>(null);
  const detailRequest = useRef(0);
  const bootstrapRequest = useRef(0);
  const rowsRequest = useRef(0);
  const inboxRequest = useRef(0);
  const expectedHeads = useRef(new Map<string, string>());
  const pendingRef = useRef(new Set<string>());
  const toastId = useRef(0);
  const toastTimers = useRef(new Set<ReturnType<typeof setTimeout>>());
  const reconcileRequest = useRef<string | null>(null);
  const committedProfile = useRef<string | null>(null);
  const profileReset = useRef<{ from: string | null } | null>(null);

  const dismissToast = useCallback((id: number) => {
    setToasts((current) => current.filter((toast) => toast.id !== id));
  }, []);

  const addToast = useCallback((tone: ToastMessage['tone'], title: string, message?: string) => {
    const id = ++toastId.current;
    setToasts((current) => [...current.slice(-3), { id, tone, title, message }]);
    const timer = setTimeout(() => {
      dismissToast(id);
      toastTimers.current.delete(timer);
    }, tone === 'error' ? 8000 : 5000);
    toastTimers.current.add(timer);
  }, [dismissToast]);

  useEffect(() => () => {
    toastTimers.current.forEach(clearTimeout);
    toastTimers.current.clear();
  }, []);

  const beginPending = useCallback((key: string): boolean => {
    if (pendingRef.current.has(key)) return false;
    pendingRef.current.add(key);
    setPending(new Set(pendingRef.current));
    return true;
  }, []);

  const endPending = useCallback((key: string) => {
    pendingRef.current.delete(key);
    setPending(new Set(pendingRef.current));
  }, []);

  const invalidateRequests = useCallback(() => {
    detailRequest.current += 1;
    bootstrapRequest.current += 1;
    rowsRequest.current += 1;
    inboxRequest.current += 1;
  }, []);

  const resetProfileState = useCallback((incrementRevision = true) => {
    invalidateRequests();
    expectedHeads.current.clear();
    reconcileRequest.current = null;
    selectedRef.current = null;
    setSelected(null);
    setDetail(null);
    setDetailError(null);
    setDetailLoading(false);
    setRowsLoading(false);
    setInboxLoading(false);
    if (incrementRevision) setProfileRevision((current) => current + 1);
  }, [invalidateRequests]);

  const loadBootstrap = useCallback(async () => {
    const request = ++bootstrapRequest.current;
    try {
      const value = await client.bootstrap();
      if (request !== bootstrapRequest.current) return null;
      committedProfile.current = value.active_profile;
      setBootstrap(value);
      return value;
    } catch (error) {
      if (request === bootstrapRequest.current && !(error instanceof ApiError && error.status === 401)) {
        addToast('error', 'Couldn’t refresh workspace', messageFor(error));
      }
      throw error;
    }
  }, [addToast, client]);

  const loadRows = useCallback(async () => {
    const request = ++rowsRequest.current;
    setRowsLoading(true);
    try {
      const value = await client.prs();
      if (request === rowsRequest.current) {
        for (const row of value) {
          if (row.head_sha) expectedHeads.current.set(prId(row), row.head_sha);
        }
        setRows(value);
      }
      return value;
    } catch (error) {
      if (request === rowsRequest.current && !(error instanceof ApiError && error.status === 401)) {
        addToast('error', 'Couldn’t refresh pull requests', messageFor(error));
      }
      throw error;
    } finally {
      if (request === rowsRequest.current) setRowsLoading(false);
    }
  }, [addToast, client]);

  const loadInbox = useCallback(async () => {
    const request = ++inboxRequest.current;
    setInboxLoading(true);
    try {
      const value = await client.inbox();
      if (request === inboxRequest.current) setInbox(value);
      return value;
    } catch (error) {
      if (request === inboxRequest.current && !(error instanceof ApiError && error.status === 401)) {
        addToast('error', 'Couldn’t refresh inbox', messageFor(error));
      }
      throw error;
    } finally {
      if (request === inboxRequest.current) setInboxLoading(false);
    }
  }, [addToast, client]);

  const loadDetail = useCallback(async (key: PrKey) => {
    const id = prId(key);
    const request = ++detailRequest.current;
    const expectedAtStart = expectedHeads.current.get(id);
    setDetailLoading(true);
    setDetailError(null);
    setDetail((current) => current && samePr(current.key, key) ? current : null);
    try {
      const value = await client.pr(key);
      if (request !== detailRequest.current || !samePr(selectedRef.current, key)) return null;
      const expectedNow = expectedHeads.current.get(id);
      const identityMatches = value.repo === key.repo && Number(value.number) === Number(key.number);
      const headChangedWhileLoading = expectedAtStart && expectedNow && expectedAtStart !== expectedNow;
      const responseIsStale = expectedNow && value.head_sha && expectedNow !== value.head_sha;
      if (!identityMatches || headChangedWhileLoading || responseIsStale) {
        if (headChangedWhileLoading) {
          queueMicrotask(() => {
            if (samePr(selectedRef.current, key)) void loadDetail(key);
          });
        } else {
          setDetailError('This pull request changed while loading. Refresh it to reconcile the latest head commit.');
        }
        return null;
      }
      if (value.head_sha) expectedHeads.current.set(id, value.head_sha);
      setDetail({ key: { repo: key.repo, number: key.number }, data: value });
      return value;
    } catch (error) {
      if (request === detailRequest.current && samePr(selectedRef.current, key)) {
        setDetailError(messageFor(error));
      }
      return null;
    } finally {
      if (request === detailRequest.current) setDetailLoading(false);
    }
  }, [client]);

  const selectPr = useCallback((key: PrKey) => {
    selectedRef.current = { repo: key.repo, number: key.number };
    setSelected(selectedRef.current);
    setDetail(null);
    reconcileRequest.current = null;
    void loadDetail(key);
  }, [loadDetail]);

  const closeDetail = useCallback(() => {
    detailRequest.current += 1;
    selectedRef.current = null;
    setSelected(null);
    setDetail(null);
    setDetailError(null);
    setDetailLoading(false);
  }, []);

  const reloadAll = useCallback(async () => {
    const previousProfile = committedProfile.current;
    const [bootstrapResult] = await Promise.allSettled([loadBootstrap()]);
    if (bootstrapResult.status === 'rejected' || !bootstrapResult.value) return [bootstrapResult];

    const profileChanged = previousProfile !== null && bootstrapResult.value.active_profile !== previousProfile;
    if (profileChanged) {
      const alreadyReset = profileReset.current?.from === previousProfile;
      resetProfileState(!alreadyReset);
      profileReset.current = null;
    }

    const key = selectedRef.current;
    const results = await Promise.allSettled([
      loadRows(),
      loadInbox(),
      ...(key ? [loadDetail(key)] : []),
    ]);
    return [bootstrapResult, ...results];
  }, [loadBootstrap, loadDetail, loadInbox, loadRows, resetProfileState]);

  useEffect(() => {
    const unauthorized = () => {
      invalidateRequests();
      expectedHeads.current.clear();
      reconcileRequest.current = null;
      selectedRef.current = null;
      setSession('unauthenticated');
      setSelected(null);
      setDetail(null);
      setDetailError(null);
      setDetailLoading(false);
      setRowsLoading(false);
      setInboxLoading(false);
      committedProfile.current = null;
      profileReset.current = null;
      setBootstrap(null);
      setLoginError('Your session expired. Enter the server token to reconnect.');
    };
    window.addEventListener('prdesk:unauthorized', unauthorized);
    return () => window.removeEventListener('prdesk:unauthorized', unauthorized);
  }, [invalidateRequests]);

  useEffect(() => {
    let active = true;
    setSession('loading');
    void client.bootstrap().then((value) => {
      if (!active) return;
      committedProfile.current = value.active_profile;
      setBootstrap(value);
      setLoginError(null);
      setSession('authenticated');
      void Promise.allSettled([loadRows(), loadInbox()]);
    }).catch((error: unknown) => {
      if (!active) return;
      setSession('unauthenticated');
      setLoginError(error instanceof ApiError && error.status === 401 ? null : messageFor(error));
    });
    return () => {
      active = false;
    };
  }, [client, loadInbox, loadRows]);

  useEffect(() => {
    if (session !== 'authenticated') return;
    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const events = new EventsClient({
      url: `${protocol}//${window.location.host}/api/v1/events`,
      onStatus: setConnection,
      onEvent: (event: ServerEvent) => {
        const key = event.repo && typeof event.number === 'number' ? { repo: event.repo, number: event.number } : null;
        if (key && event.head_sha) expectedHeads.current.set(prId(key), event.head_sha);
        const isSelected = samePr(selectedRef.current, key);
        switch (event.type) {
          case 'resync':
            void reloadAll();
            break;
          case 'rows_changed':
            void loadRows().catch(() => undefined);
            break;
          case 'pr_changed':
            void loadRows().catch(() => undefined);
            if (isSelected && key) void loadDetail(key);
            break;
          case 'inbox_changed':
            void loadInbox().catch(() => undefined);
            break;
          case 'bootstrap_changed':
            void loadBootstrap().catch(() => undefined);
            break;
          case 'profile_changed':
            profileReset.current = { from: committedProfile.current };
            resetProfileState();
            void reloadAll();
            break;
          case 'review_progress':
            if (isSelected && key) {
              setDetail((current) => {
                if (!current || !samePr(current.key, key)) return current;
                if (event.head_sha && current.data.head_sha && event.head_sha !== current.data.head_sha) return current;
                return { ...current, data: { ...current.data, review_status: event.status ?? 'running', review_progress: event.text ?? '', review_log: event.log ?? [] } };
              });
            }
            break;
          case 'review_done':
          case 'review_failed': {
            const failed = event.type === 'review_failed';
            addToast(failed ? 'error' : 'success', failed ? 'Review failed' : 'Review complete', event.text || (key ? `${key.repo} #${key.number}` : undefined));
            void loadRows().catch(() => undefined);
            if (isSelected && key) void loadDetail(key);
            break;
          }
          case 'operation_status':
            if (event.text) addToast(event.status?.includes('fail') ? 'error' : 'info', event.status === 'done' ? 'Operation complete' : event.status || 'Server update', event.text);
            break;
          default:
            break;
        }
      },
    });
    events.connect();
    return () => {
      events.close();
      setConnection('closed');
    };
  }, [addToast, loadBootstrap, loadDetail, loadInbox, loadRows, reloadAll, resetProfileState, session]);

  useEffect(() => {
    if (!selected || !detail || detailLoading || !samePr(selected, detail.key)) return;
    const row = rows.find((candidate) => samePr(candidate, selected));
    if (!row?.head_sha || !detail.data.head_sha || row.head_sha === detail.data.head_sha) {
      reconcileRequest.current = null;
      return;
    }
    const requestKey = `${prId(selected)}:${row.head_sha}`;
    if (reconcileRequest.current === requestKey) return;
    reconcileRequest.current = requestKey;
    void loadDetail(selected);
  }, [detail, detailLoading, loadDetail, rows, selected]);

  const runOperation = useCallback(async (key: string, title: string, operation: () => Promise<number>): Promise<boolean> => {
    if (!beginPending(key)) return false;
    try {
      const status = await operation();
      addToast('success', status === 202 ? `${title} queued` : title, status === 202 ? 'The server will send live progress updates.' : undefined);
      return true;
    } catch (error) {
      if (!(error instanceof ApiError && error.status === 401)) addToast('error', `${title} failed`, messageFor(error));
      return false;
    } finally {
      endPending(key);
    }
  }, [addToast, beginPending, endPending]);

  const login = useCallback(async (token: string) => {
    if (!beginPending('login')) return;
    setLoginError(null);
    try {
      await client.login(token);
      const value = await client.bootstrap();
      committedProfile.current = value.active_profile;
      setBootstrap(value);
      setSession('authenticated');
      void Promise.allSettled([loadRows(), loadInbox()]);
    } catch (error) {
      setSession('unauthenticated');
      setLoginError(error instanceof ApiError && error.status === 401 ? 'The server rejected that token. Check it and try again.' : messageFor(error));
    } finally {
      endPending('login');
    }
  }, [beginPending, client, endPending, loadInbox, loadRows]);

  const logout = useCallback(async () => {
    invalidateRequests();
    try {
      await client.logout();
    } catch {
      // Local session state is still cleared if the server is unavailable.
    } finally {
      invalidateRequests();
      expectedHeads.current.clear();
      reconcileRequest.current = null;
      selectedRef.current = null;
      setSession('unauthenticated');
      setLoginError(null);
      committedProfile.current = null;
      profileReset.current = null;
      setBootstrap(null);
      setSelected(null);
      setDetail(null);
      setDetailError(null);
      setDetailLoading(false);
      setRowsLoading(false);
      setInboxLoading(false);
      setRows([]);
      setInbox(null);
    }
  }, [client, invalidateRequests]);

  const updatePr = useCallback(async (key: PrKey, changes: PrChanges) => {
    const id = prId(key);
    if (!beginPending(`patch-${id}`)) return false;
    try {
      const result = await client.patchPr(key, changes);
      if ('repo' in result) setRows((current) => current.map((row) => samePr(row, key) ? result : row));
      else {
        setRows((current) => current.map((row) => samePr(row, key) ? { ...row, ...changes } : row));
        setDetail((current) => current && samePr(current.key, key) ? { ...current, data: { ...current.data, ...changes } } : current);
      }
      addToast('success', 'Pull request updated', `${key.repo} #${key.number}`);
      return true;
    } catch (error) {
      addToast('error', 'Couldn’t update pull request', messageFor(error));
      return false;
    } finally {
      endPending(`patch-${id}`);
    }
  }, [addToast, beginPending, client, endPending]);

  const batchUpdate = useCallback(async (keys: PrKey[], changes: PrChanges) => {
    if (!keys.length || !beginPending('batch')) return false;
    try {
      await client.patchPrs(keys, changes);
      setRows((current) => current.map((row) => keys.some((key) => samePr(key, row)) ? { ...row, ...changes } : row));
      setDetail((current) => current && keys.some((key) => samePr(key, current.key)) ? { ...current, data: { ...current.data, ...changes } } : current);
      addToast('success', `Updated ${keys.length} pull request${keys.length === 1 ? '' : 's'}`);
      return true;
    } catch (error) {
      addToast('error', 'Batch update failed', messageFor(error));
      return false;
    } finally {
      endPending('batch');
    }
  }, [addToast, beginPending, client, endPending]);

  const refreshPr = useCallback((key: PrKey) => runOperation(`refresh-${prId(key)}`, 'Pull request refresh', () => client.refreshPr(key)), [client, runOperation]);
  const reviewPr = useCallback(async (key: PrKey) => {
    const started = await runOperation(`review-${prId(key)}`, 'AI review', () => client.reviewPr(key));
    if (started) setDetail((current) => current && samePr(current.key, key) ? { ...current, data: { ...current.data, review_status: 'queued', review_progress: 'Review queued by the server.' } } : current);
    return started;
  }, [client, runOperation]);
  const importPr = useCallback((url: string) => runOperation('import', 'Pull request import', () => client.importPr(url)), [client, runOperation]);
  const refresh = useCallback(() => runOperation('refresh', 'Data refresh', () => client.refresh()), [client, runOperation]);
  const sync = useCallback(() => runOperation('sync', 'Repository sync', () => client.sync()), [client, runOperation]);
  const syncAssigned = useCallback(() => runOperation('sync-assigned', 'Assigned PR sync', () => client.syncAssigned()), [client, runOperation]);
  const setProfile = useCallback(async (name: string) => {
    const changed = await runOperation('profile', 'Profile change', () => client.setProfile(name));
    if (changed) await reloadAll();
    return changed;
  }, [client, reloadAll, runOperation]);

  const refreshInbox = useCallback(async (options: { all?: boolean; more?: boolean } = {}) => {
    const started = await runOperation('inbox-refresh', 'Inbox refresh', () => client.refreshInbox(options));
    if (started) await loadInbox().catch(() => undefined);
    return started;
  }, [client, loadInbox, runOperation]);

  const markInboxRead = useCallback(async (row: InboxRow) => {
    setInbox((current) => current ? { ...current, rows: current.rows.map((item) => item.id === row.id ? { ...item, unread: false } : item) } : current);
    const started = await runOperation(`inbox-read-${row.id}`, 'Mark as read', () => client.markInboxRead(row.id));
    if (!started) await loadInbox().catch(() => undefined);
    return started;
  }, [client, loadInbox, runOperation]);

  const markAllInboxRead = useCallback(async () => {
    setInbox((current) => current ? { ...current, rows: current.rows.map((row) => ({ ...row, unread: false })) } : current);
    const started = await runOperation('inbox-read-all', 'Mark all read', () => client.markAllInboxRead());
    if (!started) await loadInbox().catch(() => undefined);
    return started;
  }, [client, loadInbox, runOperation]);

  const addInboxReview = useCallback(async (row: InboxRow) => {
    const started = await runOperation(`inbox-add-${row.id}`, 'Add to review queue', () => client.addInboxReview(row.id));
    if (started) {
      setInbox((current) => current ? { ...current, rows: current.rows.map((item) => item.id === row.id ? { ...item, added: true } : item) } : current);
      void loadRows().catch(() => undefined);
    }
    return started;
  }, [client, loadRows, runOperation]);

  return {
    session,
    loginError,
    bootstrap,
    rows,
    rowsLoading,
    inbox,
    inboxLoading,
    selected,
    detail: detail && selected && samePr(detail.key, selected) ? detail.data : null,
    detailLoading,
    detailError,
    pending,
    connection,
    toasts,
    profileRevision,
    login,
    logout,
    selectPr,
    closeDetail,
    loadBootstrap,
    loadDetail,
    loadInbox,
    loadRows,
    updatePr,
    batchUpdate,
    refreshPr,
    reviewPr,
    importPr,
    refresh,
    sync,
    syncAssigned,
    setProfile,
    refreshInbox,
    markInboxRead,
    markAllInboxRead,
    addInboxReview,
    dismissToast,
  };
}
