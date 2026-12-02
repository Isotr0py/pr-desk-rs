import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../lib/api';
import type { ApiClient } from '../lib/api';
import { ApiError, isProfileMismatch } from '../lib/api';
import { EventsClient } from '../lib/events';
import type { ConnectionStatus } from '../lib/events';
import { failedView, loadingView, readyView } from './viewState';
import { notificationPreviewKey, prId, samePr } from '../lib/utils';
import { applyReviewBundle, emptyReviewDraft, optimisticReviewMessage, reviewDraftKey, reviewErrorKey, reviewIsPending, upsertReviewMessage } from './review';
import type {
  Bootstrap,
  InboxPage,
  InboxRow,
  MutationScope,
  NotificationPreview,
  PrChanges,
  PrDetail,
  PrKey,
  PrRow,
  ReviewComposerDraft,
  ReviewInteractionRequest,
  ReviewMessage,
  ServerEvent,
  ToastMessage,
} from '../types';

export type SessionState = 'loading' | 'authenticated' | 'unauthenticated' | 'error';

interface DetailState {
  key: PrKey;
  data: PrDetail;
}

interface PreviewState {
  row: InboxRow;
  key: PrKey | null;
}

function messageFor(error: unknown): string {
  return error instanceof Error ? error.message : 'An unexpected error occurred.';
}

export function useWorkbench(client: ApiClient = api) {
  const [session, setSession] = useState<SessionState>('loading');
  const [sessionRevision, setSessionRevision] = useState(0);
  const [loginError, setLoginError] = useState<string | null>(null);
  const [bootstrap, setBootstrap] = useState<Bootstrap | null>(null);
  const [rows, setRows] = useState<PrRow[]>([]);
  const [rowsLoading, setRowsLoading] = useState(true);
  const [rowsError, setRowsError] = useState<string | null>(null);
  const [inbox, setInbox] = useState<InboxPage | null>(null);
  const [inboxLoading, setInboxLoading] = useState(true);
  const [inboxError, setInboxError] = useState<string | null>(null);
  const [selected, setSelected] = useState<PrKey | null>(null);
  const [detail, setDetail] = useState<DetailState | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [reviewErrors, setReviewErrors] = useState<Record<string, string>>({});
  const [reviewDrafts, setReviewDrafts] = useState<Record<string, ReviewComposerDraft>>({});
  const [preview, setPreview] = useState<PreviewState | null>(null);
  const [previewDetail, setPreviewDetail] = useState<NotificationPreview | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [pending, setPending] = useState<Set<string>>(new Set());
  const [connection, setConnection] = useState<ConnectionStatus>('closed');
  const [toasts, setToasts] = useState<ToastMessage[]>([]);
  const [profileRevision, setProfileRevision] = useState(0);

  const selectedRef = useRef<PrKey | null>(null);
  const previewRef = useRef<PreviewState | null>(null);
  const detailRequest = useRef(0);
  const detailRef = useRef<DetailState | null>(null);
  detailRef.current = detail;
  const reviewRequest = useRef(0);
  const reviewMessageSequence = useRef(0);
  const previewRequest = useRef(0);
  const bootstrapRequest = useRef(0);
  const rowsRequest = useRef(0);
  const inboxRequest = useRef(0);
  const expectedHeads = useRef(new Map<string, string>());
  const pendingRef = useRef(new Map<string, number>());
  const pendingSequence = useRef(0);
  const toastId = useRef(0);
  const toastTimers = useRef(new Set<ReturnType<typeof setTimeout>>());
  const reconcileRequest = useRef<string | null>(null);
  const committedProfile = useRef<string | null>(null);
  const committedGeneration = useRef<number | null>(null);
  const profileReset = useRef<{ from: string | null } | null>(null);
  const profileEpoch = useRef(0);
  const reloadAllRef = useRef<() => void>(() => undefined);

  const mutationScope = useCallback((): MutationScope => ({
    profile: committedProfile.current ?? '',
    generation: committedGeneration.current,
  }), []);

  const updateReviewError = useCallback((key: PrKey, runId: string | null | undefined, message: string | null) => {
    const id = reviewErrorKey(key, runId);
    setReviewErrors((current) => {
      if (message === null) {
        if (!(id in current)) return current;
        const next = { ...current };
        delete next[id];
        return next;
      }
      return current[id] === message ? current : { ...current, [id]: message };
    });
  }, []);

  const recoverMutationError = useCallback((error: unknown, epoch: number): boolean => {
    if (!isProfileMismatch(error)) return false;
    if (epoch === profileEpoch.current) reloadAllRef.current();
    return true;
  }, []);

  const clearToasts = useCallback(() => {
    toastTimers.current.forEach(clearTimeout);
    toastTimers.current.clear();
    setToasts([]);
  }, []);

  const dismissToast = useCallback((id: number) => {
    setToasts((current) => current.filter((toast) => toast.id !== id));
  }, []);

  const addToast = useCallback((tone: ToastMessage['tone'], title: string, message?: string, epoch = profileEpoch.current) => {
    if (epoch !== profileEpoch.current) return;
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

  const beginPending = useCallback((key: string, epoch = profileEpoch.current): number | null => {
    if (epoch !== profileEpoch.current || pendingRef.current.has(key)) return null;
    const token = ++pendingSequence.current;
    pendingRef.current.set(key, token);
    setPending(new Set(pendingRef.current.keys()));
    return token;
  }, []);

  const endPending = useCallback((key: string, token: number, epoch: number) => {
    if (epoch !== profileEpoch.current || pendingRef.current.get(key) !== token) return;
    pendingRef.current.delete(key);
    setPending(new Set(pendingRef.current.keys()));
  }, []);

  const clearPending = useCallback(() => {
    pendingRef.current.clear();
    setPending(new Set());
  }, []);

  const invalidateRequests = useCallback(() => {
    detailRequest.current += 1;
    reviewRequest.current += 1;
    previewRequest.current += 1;
    bootstrapRequest.current += 1;
    rowsRequest.current += 1;
    inboxRequest.current += 1;
  }, []);

  const resetProfileState = useCallback((incrementRevision = true) => {
    profileEpoch.current += 1;
    invalidateRequests();
    expectedHeads.current.clear();
    reconcileRequest.current = null;
    selectedRef.current = null;
    previewRef.current = null;
    clearPending();
    clearToasts();
    setSelected(null);
    setDetail(null);
    setDetailError(null);
    setReviewErrors({});
    setReviewDrafts({});
    setDetailLoading(false);
    setPreview(null);
    setPreviewDetail(null);
    setPreviewError(null);
    setPreviewLoading(false);
    setRows([]);
    setInbox(null);
    setRowsError(null);
    setInboxError(null);
    setRowsLoading(true);
    setInboxLoading(true);
    if (incrementRevision) setProfileRevision((current) => current + 1);
  }, [clearPending, clearToasts, invalidateRequests]);

  const loadBootstrap = useCallback(async () => {
    const epoch = profileEpoch.current;
    const request = ++bootstrapRequest.current;
    try {
      const value = await client.bootstrap();
      if (epoch !== profileEpoch.current || request !== bootstrapRequest.current) return null;
      committedGeneration.current = value.generation ?? value.profile_generation ?? (
        committedProfile.current && committedProfile.current !== value.active_profile
          ? (committedGeneration.current ?? 1) + 1
          : committedGeneration.current ?? 1
      );
      committedProfile.current = value.active_profile;
      setBootstrap(value);
      return value;
    } catch (error) {
      if (epoch === profileEpoch.current && request === bootstrapRequest.current && !(error instanceof ApiError && error.status === 401)) {
        addToast('error', 'Couldn’t refresh workspace', messageFor(error), epoch);
      }
      throw error;
    }
  }, [addToast, client]);

  const loadRows = useCallback(async () => {
    const epoch = profileEpoch.current;
    const request = ++rowsRequest.current;
    if (epoch === profileEpoch.current) {
      setRowsLoading(true);
      setRowsError(null);
    }
    try {
      const value = await client.prs();
      if (epoch === profileEpoch.current && request === rowsRequest.current) {
        for (const row of value) {
          if (row.head_sha) expectedHeads.current.set(prId(row), row.head_sha);
        }
        setRows(value);
      }
      return value;
    } catch (error) {
      if (epoch === profileEpoch.current && request === rowsRequest.current && !(error instanceof ApiError && error.status === 401)) {
        setRowsError(messageFor(error));
        addToast('error', 'Couldn’t refresh pull requests', messageFor(error), epoch);
      }
      throw error;
    } finally {
      if (epoch === profileEpoch.current && request === rowsRequest.current) setRowsLoading(false);
    }
  }, [addToast, client]);

  const loadInbox = useCallback(async () => {
    const epoch = profileEpoch.current;
    const request = ++inboxRequest.current;
    if (epoch === profileEpoch.current) {
      setInboxLoading(true);
      setInboxError(null);
    }
    try {
      const value = await client.inbox();
      if (epoch === profileEpoch.current && request === inboxRequest.current) setInbox(value);
      return value;
    } catch (error) {
      if (epoch === profileEpoch.current && request === inboxRequest.current && !(error instanceof ApiError && error.status === 401)) {
        setInboxError(messageFor(error));
        addToast('error', 'Couldn’t refresh inbox', messageFor(error), epoch);
      }
      throw error;
    } finally {
      if (epoch === profileEpoch.current && request === inboxRequest.current) setInboxLoading(false);
    }
  }, [addToast, client]);

  const loadReview = useCallback(async (key: PrKey) => {
    const epoch = profileEpoch.current;
    const scope = mutationScope();
    const request = ++reviewRequest.current;
    const current = detailRef.current;
    const runId = current && samePr(current.key, key) ? current.data.review.run?.id : null;
    if (scope.generation === null) return null;
    try {
      const [bundle, messages] = await Promise.all([
        client.reviewRun(key, scope.profile, scope.generation),
        client.reviewMessages(key, scope.profile, scope.generation),
      ]);
      if (epoch !== profileEpoch.current || request !== reviewRequest.current || !samePr(selectedRef.current, key)) return null;
      if (bundle.run && (bundle.run.repo !== key.repo || Number(bundle.run.number) !== Number(key.number))) return null;
      updateReviewError(key, runId, null);
      setDetail((current) => current && samePr(current.key, key)
        ? { ...current, data: { ...current.data, review: applyReviewBundle(current.data.review, bundle, messages, current.data.head_sha) } }
        : current);
      return bundle;
    } catch (error) {
      if (recoverMutationError(error, epoch)) return null;
      if (epoch === profileEpoch.current && request === reviewRequest.current && samePr(selectedRef.current, key) && !(error instanceof ApiError && error.status === 401)) {
        updateReviewError(key, runId, `Couldn’t refresh review activity. ${messageFor(error)}`);
      }
      return null;
    }
  }, [client, mutationScope, recoverMutationError, updateReviewError]);

  const loadDetail = useCallback(async (key: PrKey) => {
    const epoch = profileEpoch.current;
    const id = prId(key);
    const request = ++detailRequest.current;
    const expectedAtStart = expectedHeads.current.get(id);
    if (epoch === profileEpoch.current) {
      setDetailLoading(true);
      setDetailError(null);
      setDetail((current) => current && samePr(current.key, key) ? current : null);
    }
    try {
      const value = await client.pr(key);
      if (epoch !== profileEpoch.current || request !== detailRequest.current || !samePr(selectedRef.current, key)) return null;
      const expectedNow = expectedHeads.current.get(id);
      const identityMatches = value.repo === key.repo && Number(value.number) === Number(key.number);
      const headChangedWhileLoading = expectedAtStart && expectedNow && expectedAtStart !== expectedNow;
      const responseIsStale = expectedNow && value.head_sha && expectedNow !== value.head_sha;
      if (!identityMatches || headChangedWhileLoading || responseIsStale) {
        if (headChangedWhileLoading) {
          queueMicrotask(() => {
            if (epoch === profileEpoch.current && samePr(selectedRef.current, key)) void loadDetail(key);
          });
        } else {
          setDetailError('This pull request changed while loading. Refresh it to reconcile the latest head commit.');
        }
        return null;
      }
      if (value.head_sha) expectedHeads.current.set(id, value.head_sha);
      setDetail({ key: { repo: key.repo, number: key.number }, data: value });
      void loadReview(key);
      return value;
    } catch (error) {
      if (epoch === profileEpoch.current && request === detailRequest.current && samePr(selectedRef.current, key)) {
        setDetailError(messageFor(error));
      }
      return null;
    } finally {
      if (epoch === profileEpoch.current && request === detailRequest.current) setDetailLoading(false);
    }
  }, [client, loadReview]);

  const selectPr = useCallback((key: PrKey) => {
    selectedRef.current = { repo: key.repo, number: key.number };
    setSelected(selectedRef.current);
    setDetail(null);
    reconcileRequest.current = null;
    void loadDetail(key);
  }, [loadDetail]);

  const closeDetail = useCallback(() => {
    detailRequest.current += 1;
    reviewRequest.current += 1;
    selectedRef.current = null;
    setSelected(null);
    setDetail(null);
    setDetailError(null);
    setDetailLoading(false);
  }, []);

  const loadPreview = useCallback(async (state: PreviewState, refresh = false) => {
    const epoch = profileEpoch.current;
    const scope = mutationScope();
    const request = ++previewRequest.current;
    const previous = previewRef.current;
    const sameSelection = previous && String(previous.row.id) === String(state.row.id);
    previewRef.current = state;
    setPreview(state);
    if (!sameSelection) setPreviewDetail(null);
    setPreviewError(null);
    if (!state.key) {
      setPreviewDetail(null);
      setPreviewLoading(false);
      return null;
    }
    if (refresh && scope.generation === null) {
      setPreviewError('The workspace is changing profiles. Try again after it finishes loading.');
      setPreviewLoading(false);
      return null;
    }
    setPreviewLoading(true);
    try {
      const value = refresh
        ? await client.requestNotificationPreview(state.row.id, scope.profile, scope.generation)
        : await client.notificationPreview(state.row.id);
      const current = previewRef.current;
      const currentId = current ? String(current.row.id) : null;
      if (epoch !== profileEpoch.current || request !== previewRequest.current || currentId !== String(state.row.id)) return null;
      const identityMatches = value.thread_id === String(state.row.id)
        && state.key
        && value.repo === state.key.repo
        && Number(value.number) === Number(state.key.number);
      if (!identityMatches) {
        setPreviewError('The notification changed while its preview was loading. Refresh to try again.');
        return null;
      }
      setPreviewDetail(value);
      setPreviewError(value.view.error?.message ?? null);
      return value;
    } catch (error) {
      if (recoverMutationError(error, epoch)) return null;
      if (epoch === profileEpoch.current && request === previewRequest.current) setPreviewError(messageFor(error));
      return null;
    } finally {
      if (epoch === profileEpoch.current && request === previewRequest.current) setPreviewLoading(false);
    }
  }, [client, mutationScope, recoverMutationError]);

  const selectInboxPreview = useCallback((row: InboxRow) => {
    const key = notificationPreviewKey(row);
    void loadPreview({ row, key }, true);
  }, [loadPreview]);

  const closeInboxPreview = useCallback(() => {
    previewRequest.current += 1;
    previewRef.current = null;
    setPreview(null);
    setPreviewDetail(null);
    setPreviewError(null);
    setPreviewLoading(false);
  }, []);

  const refreshInboxPreview = useCallback(() => {
    if (previewRef.current) void loadPreview(previewRef.current, true);
  }, [loadPreview]);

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
    const currentPreview = previewRef.current;
    const results = await Promise.allSettled([
      loadRows(),
      loadInbox(),
      ...(key ? [loadDetail(key)] : []),
      ...(currentPreview?.key ? [loadPreview(currentPreview)] : []),
    ]);
    return [bootstrapResult, ...results];
  }, [loadBootstrap, loadDetail, loadInbox, loadPreview, loadRows, resetProfileState]);
  reloadAllRef.current = () => void reloadAll();

  useEffect(() => {
    const unauthorized = () => {
      profileEpoch.current += 1;
      invalidateRequests();
      expectedHeads.current.clear();
      reconcileRequest.current = null;
      selectedRef.current = null;
      previewRef.current = null;
      clearPending();
      clearToasts();
      setSession('unauthenticated');
      setSelected(null);
      setDetail(null);
      setDetailError(null);
      setReviewErrors({});
      setReviewDrafts({});
      setDetailLoading(false);
      setPreview(null);
      setPreviewDetail(null);
      setPreviewError(null);
      setPreviewLoading(false);
      setRows([]);
      setInbox(null);
      setRowsError(null);
      setInboxError(null);
      setRowsLoading(false);
      setInboxLoading(false);
      committedProfile.current = null;
      profileReset.current = null;
      setBootstrap(null);
      setLoginError('Your session expired. Enter the server token to reconnect.');
    };
    window.addEventListener('prdesk:unauthorized', unauthorized);
    return () => window.removeEventListener('prdesk:unauthorized', unauthorized);
  }, [clearPending, clearToasts, invalidateRequests]);

  useEffect(() => {
    let active = true;
    const epoch = ++profileEpoch.current;
    invalidateRequests();
    clearPending();
    setSession('loading');
    void client.bootstrap().then((value) => {
      if (!active || epoch !== profileEpoch.current) return;
      committedGeneration.current = value.generation ?? value.profile_generation ?? (
        committedProfile.current && committedProfile.current !== value.active_profile
          ? (committedGeneration.current ?? 1) + 1
          : committedGeneration.current ?? 1
      );
      committedProfile.current = value.active_profile;
      setBootstrap(value);
      setLoginError(null);
      setSession('authenticated');
      void Promise.allSettled([loadRows(), loadInbox()]);
    }).catch((error: unknown) => {
      if (!active || epoch !== profileEpoch.current) return;
      setSession(error instanceof ApiError && error.status === 401 ? 'unauthenticated' : 'error');
      setLoginError(error instanceof ApiError && error.status === 401 ? null : messageFor(error));
    });
    return () => {
      active = false;
    };
  }, [clearPending, client, invalidateRequests, loadInbox, loadRows, sessionRevision]);

  const retrySession = useCallback(() => {
    setSessionRevision((current) => current + 1);
  }, []);

  useEffect(() => {
    if (session !== 'authenticated') return;
    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const events = new EventsClient({
      url: `${protocol}//${window.location.host}/api/v1/events`,
      onStatus: setConnection,
      onEvent: (event: ServerEvent) => {
        if (event.profile && committedProfile.current && event.profile !== committedProfile.current) return;
        const epoch = profileEpoch.current;
        const key = event.repo && typeof event.number === 'number' ? { repo: event.repo, number: event.number } : null;
        if (key && event.head_sha && !event.type.startsWith('review_')) expectedHeads.current.set(prId(key), event.head_sha);
        const isSelected = samePr(selectedRef.current, key);
        switch (event.type) {
          case 'resync':
            void reloadAll();
            break;
          case 'rows_changed':
            void loadRows().catch(() => undefined);
            if (previewRef.current) void loadPreview(previewRef.current);
            break;
          case 'pr_changed':
            void loadRows().catch(() => undefined);
            if (isSelected && key) void loadDetail(key);
            if (key && previewRef.current?.key && samePr(previewRef.current.key, key) && previewRef.current) void loadPreview(previewRef.current);
            break;
          case 'inbox_changed':
            void loadInbox().catch(() => undefined);
            break;
          case 'notification_changed':
          case 'notification_preview_changed':
            if (previewRef.current) void loadPreview(previewRef.current);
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
                if (epoch !== profileEpoch.current || !current || !samePr(current.key, key)) return current;
                if (event.head_sha && current.data.head_sha && event.head_sha !== current.data.head_sha) return current;
                return { ...current, data: { ...current.data, review_status: event.status ?? 'running', review_progress: event.text ?? '' } };
              });
            }
            break;
          case 'review_done':
          case 'review_failed':
          case 'review_settled': {
            const failed = event.type === 'review_failed' || event.status === 'failed';
            addToast(failed ? 'error' : 'success', failed ? 'Review failed' : 'Review complete', event.text || (key ? `${key.repo} #${key.number}` : undefined), epoch);
            void loadRows().catch(() => undefined);
            if (isSelected && key) void loadDetail(key);
            break;
          }
          case 'review_run_progress':
            if (isSelected && key) {
              setDetail((current) => {
                if (epoch !== profileEpoch.current || !current || !samePr(current.key, key)) return current;
                if (event.head_sha && current.data.head_sha && event.head_sha !== current.data.head_sha) return current;
                const currentRun = current.data.review.run;
                if (currentRun && event.run_id !== currentRun.id) return current;
                const run = currentRun && event.run_id === currentRun.id ? {
                  ...currentRun,
                  status: event.status ?? currentRun.status,
                  phase: event.phase ?? currentRun.phase,
                  agent_id: event.agent_id ?? currentRun.agent_id,
                  error: event.status === 'failed' ? event.text ?? currentRun.error : null,
                } : currentRun;
                return { ...current, data: { ...current.data, review_status: event.status ?? 'running', review_progress: event.text ?? '', review: { ...current.data.review, run } } };
              });
              void loadReview(key);
            }
            break;
          case 'review_run_finished':
            if (isSelected && key) {
              if (event.status === 'failed') addToast('error', 'Review failed', event.text || `${key.repo} #${key.number}`, epoch);
              void loadRows().catch(() => undefined);
              void loadDetail(key);
            }
            break;
          case 'review_interaction_settled':
            if (isSelected && key) {
              if (event.status === 'failed') addToast('error', 'Review feedback failed', event.text || 'Your draft is still available to retry.', epoch);
              void loadReview(key);
            }
            break;
          case 'operation_status':
            if (event.text) addToast(event.status?.includes('fail') ? 'error' : 'info', event.status === 'done' ? 'Operation complete' : event.status || 'Server update', event.text, epoch);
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
  }, [addToast, loadBootstrap, loadDetail, loadInbox, loadPreview, loadReview, loadRows, reloadAll, resetProfileState, session]);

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

  useEffect(() => {
    if (!selected || detail || detailLoading) return;
    const row = rows.find((candidate) => samePr(candidate, selected));
    if (!row?.head_sha) return;
    const expected = expectedHeads.current.get(prId(selected));
    if (expected === row.head_sha && !detailError) {
      reconcileRequest.current = null;
      void loadDetail(selected);
    }
  }, [detail, detailError, detailLoading, loadDetail, rows, selected]);

  const runOperation = useCallback(async (key: string, title: string, operation: (scope: MutationScope) => Promise<number>): Promise<boolean> => {
    const epoch = profileEpoch.current;
    const scope = mutationScope();
    if (scope.generation === null) return false;
    const token = beginPending(key, epoch);
    if (token === null) return false;
    try {
      const status = await operation(scope);
      if (epoch === profileEpoch.current) addToast('success', status === 202 ? `${title} queued` : title, status === 202 ? 'The server will send live progress updates.' : undefined, epoch);
      return epoch === profileEpoch.current;
    } catch (error) {
      if (recoverMutationError(error, epoch)) return false;
      if (epoch === profileEpoch.current && !(error instanceof ApiError && error.status === 401)) addToast('error', `${title} failed`, messageFor(error), epoch);
      return false;
    } finally {
      endPending(key, token, epoch);
    }
  }, [addToast, beginPending, endPending, mutationScope, recoverMutationError]);

  const login = useCallback(async (tokenValue: string): Promise<boolean> => {
    const epoch = profileEpoch.current;
    const token = beginPending('login', epoch);
    if (token === null) return false;
    setLoginError(null);
    try {
      await client.login(tokenValue);
      const value = await client.bootstrap();
      if (epoch !== profileEpoch.current) return false;
      committedGeneration.current = value.generation ?? value.profile_generation ?? (
        committedProfile.current && committedProfile.current !== value.active_profile
          ? (committedGeneration.current ?? 1) + 1
          : committedGeneration.current ?? 1
      );
      committedProfile.current = value.active_profile;
      setBootstrap(value);
      setSession('authenticated');
      void Promise.allSettled([loadRows(), loadInbox()]);
      return true;
    } catch (error) {
      if (epoch === profileEpoch.current) {
        setSession('unauthenticated');
        setLoginError(error instanceof ApiError && error.status === 401 ? 'The server rejected that token. Check it and try again.' : messageFor(error));
      }
      return false;
    } finally {
      endPending('login', token, epoch);
    }
  }, [beginPending, client, endPending, loadInbox, loadRows]);

  const logout = useCallback(async () => {
    profileEpoch.current += 1;
    invalidateRequests();
    clearPending();
    clearToasts();
    try {
      await client.logout();
    } catch {
      // Local session state is still cleared if the server is unavailable.
    } finally {
      expectedHeads.current.clear();
      reconcileRequest.current = null;
      selectedRef.current = null;
      previewRef.current = null;
      setSession('unauthenticated');
      setLoginError(null);
      committedProfile.current = null;
      profileReset.current = null;
      setBootstrap(null);
      setSelected(null);
      setDetail(null);
      setDetailError(null);
      setReviewErrors({});
      setReviewDrafts({});
      setDetailLoading(false);
      setPreview(null);
      setPreviewDetail(null);
      setPreviewError(null);
      setPreviewLoading(false);
      setRows([]);
      setInbox(null);
      setRowsError(null);
      setInboxError(null);
      setRowsLoading(false);
      setInboxLoading(false);
    }
  }, [clearPending, clearToasts, client, invalidateRequests]);

  const updatePr = useCallback(async (key: PrKey, changes: PrChanges) => {
    const id = prId(key);
    const epoch = profileEpoch.current;
    const scope = mutationScope();
    if (scope.generation === null) return false;
    const token = beginPending(`patch-${id}`, epoch);
    if (token === null) return false;
    try {
      const result = await client.patchPr(key, changes, scope.profile, scope.generation);
      if (epoch !== profileEpoch.current) return false;
      if ('repo' in result) setRows((current) => current.map((row) => samePr(row, key) ? { ...row, ...result } : row));
      else {
        setRows((current) => current.map((row) => samePr(row, key) ? { ...row, ...changes } : row));
        setDetail((current) => current && samePr(current.key, key) ? { ...current, data: { ...current.data, ...changes } } : current);
      }
      addToast('success', 'Pull request updated', `${key.repo} #${key.number}`, epoch);
      return true;
    } catch (error) {
      if (recoverMutationError(error, epoch)) return false;
      if (epoch === profileEpoch.current) addToast('error', 'Couldn’t update pull request', messageFor(error), epoch);
      return false;
    } finally {
      endPending(`patch-${id}`, token, epoch);
    }
  }, [addToast, beginPending, client, endPending, mutationScope, recoverMutationError]);

  const batchUpdate = useCallback(async (keys: PrKey[], changes: PrChanges) => {
    const epoch = profileEpoch.current;
    const scope = mutationScope();
    const uniqueKeys = keys.filter((key, index) => keys.findIndex((candidate) => samePr(candidate, key)) === index);
    const token = scope.generation === null ? null : beginPending('batch', epoch);
    if (!uniqueKeys.length || token === null) {
      if (token !== null) endPending('batch', token, epoch);
      return false;
    }
    try {
      for (let offset = 0; offset < uniqueKeys.length; offset += 100) {
        await client.patchPrs(uniqueKeys.slice(offset, offset + 100), changes, scope.profile, scope.generation);
      }
      if (epoch !== profileEpoch.current) return false;
      setRows((current) => current.map((row) => uniqueKeys.some((key) => samePr(key, row)) ? { ...row, ...changes } : row));
      setDetail((current) => current && uniqueKeys.some((key) => samePr(key, current.key)) ? { ...current, data: { ...current.data, ...changes } } : current);
      addToast('success', `Updated ${uniqueKeys.length} pull request${uniqueKeys.length === 1 ? '' : 's'}`, undefined, epoch);
      return true;
    } catch (error) {
      if (recoverMutationError(error, epoch)) return false;
      if (epoch === profileEpoch.current) {
        addToast('error', 'Batch update failed', messageFor(error), epoch);
        void loadRows().catch(() => undefined);
      }
      return false;
    } finally {
      endPending('batch', token, epoch);
    }
  }, [addToast, beginPending, client, endPending, loadRows, mutationScope, recoverMutationError]);

  const refreshPr = useCallback((key: PrKey) => runOperation(`refresh-${prId(key)}`, 'Pull request refresh', (scope) => client.refreshPr(key, scope.profile, scope.generation)), [client, runOperation]);
  const reviewPr = useCallback(async (key: PrKey) => {
    const epoch = profileEpoch.current;
    const id = prId(key);
    const current = detailRef.current;
    if (pendingRef.current.has(`review-interaction-${id}`) || (current && samePr(current.key, key) && reviewIsPending(current.data.review, current.data.review_status))) return false;
    const started = await runOperation(`review-${id}`, 'AI review', (scope) => client.reviewPr(key, scope.profile, scope.generation));
    if (started && epoch === profileEpoch.current) {
      setDetail((current) => current && samePr(current.key, key) ? { ...current, data: { ...current.data, review_status: 'queued', review_progress: 'Review queued by the server.' } } : current);
    }
    return started;
  }, [client, runOperation]);
  const sendReviewInteraction = useCallback(async (key: PrKey, runId: string | null | undefined, draft: ReviewComposerDraft, retry = false, headSha?: string): Promise<boolean> => {
    const text = draft.text.trim();
    if (!text) return false;
    const currentDetail = detailRef.current;
    if (currentDetail && samePr(currentDetail.key, key) && reviewIsPending(currentDetail.data.review, currentDetail.data.review_status)) return false;
    const epoch = profileEpoch.current;
    const scope = mutationScope();
    if (scope.generation === null) return false;
    const pendingKey = `review-interaction-${prId(key)}`;
    const token = beginPending(pendingKey, epoch);
    if (token === null) return false;
    const clientId = draft.clientId ?? `web-${globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${++reviewMessageSequence.current}`}`;
    const request: ReviewInteractionRequest = { client_id: clientId, text, anchor: draft.anchor, retry };
    const draftId = reviewDraftKey(key, runId, headSha);
    const optimisticId = -++reviewMessageSequence.current;
    updateReviewError(key, runId, null);
    setReviewDrafts((current) => ({ ...current, [draftId]: { ...draft, text, clientId } }));
    setDetail((current) => current && samePr(current.key, key)
      ? { ...current, data: { ...current.data, review: upsertReviewMessage(current.data.review, optimisticReviewMessage(key, runId ?? current.data.review.run?.id ?? null, request, optimisticId)) } }
      : current);
    try {
      const result = await client.reviewInteraction(key, request, scope.profile, scope.generation);
      if (epoch !== profileEpoch.current) return false;
      setDetail((current) => {
        if (!current || !samePr(current.key, key)) return current;
        const existing = current.data.review.discussion?.find((message) => message.client_id === clientId);
        if (!existing) return current;
        return { ...current, data: { ...current.data, review: upsertReviewMessage(current.data.review, { ...existing, id: result.message_id, run_id: result.run_id ?? existing.run_id, status: result.status, error: null }) } };
      });
      setReviewDrafts((current) => {
        if (current[draftId]?.clientId !== clientId) return current;
        const next = { ...current };
        delete next[draftId];
        return next;
      });
      await loadReview(key);
      return epoch === profileEpoch.current;
    } catch (error) {
      if (recoverMutationError(error, epoch)) return false;
      if (epoch === profileEpoch.current && !(error instanceof ApiError && error.status === 401)) {
        const message = messageFor(error);
        updateReviewError(key, runId, `Your feedback was not accepted. Your draft is preserved so you can retry. ${message}`);
        setDetail((current) => {
          if (!current || !samePr(current.key, key)) return current;
          const existing = current.data.review.discussion?.find((item) => item.client_id === clientId);
          if (!existing) return current;
          return { ...current, data: { ...current.data, review: upsertReviewMessage(current.data.review, { ...existing, status: 'failed', error: message }) } };
        });
      }
      return false;
    } finally {
      endPending(pendingKey, token, epoch);
    }
  }, [beginPending, client, endPending, loadReview, mutationScope, recoverMutationError, updateReviewError]);

  const retryReviewInteraction = useCallback(async (key: PrKey, message: ReviewMessage, headSha?: string): Promise<boolean> => {
    const request = message.draft?.request;
    if (!request?.client_id) return false;
    return sendReviewInteraction(key, message.run_id, { text: request.text, anchor: request.anchor ?? message.anchor ?? {}, clientId: request.client_id }, true, headSha);
  }, [sendReviewInteraction]);

  const importPr = useCallback((url: string) => runOperation('import', 'Pull request import', (scope) => client.importPr(url, scope.profile, scope.generation)), [client, runOperation]);
  const refresh = useCallback(() => runOperation('refresh', 'Data refresh', (scope) => client.refresh(scope.profile, scope.generation)), [client, runOperation]);
  const sync = useCallback(() => runOperation('sync', 'Repository sync', (scope) => client.sync(scope.profile, scope.generation)), [client, runOperation]);
  const syncAssigned = useCallback(() => runOperation('sync-assigned', 'Assigned PR sync', (scope) => client.syncAssigned(scope.profile, scope.generation)), [client, runOperation]);
  const setProfile = useCallback(async (name: string) => {
    const changed = await runOperation('profile', 'Profile change', (scope) => client.setProfile(name, scope.profile, scope.generation));
    if (changed) await reloadAll();
    return changed;
  }, [client, reloadAll, runOperation]);

  const refreshInbox = useCallback(async (options: { all?: boolean; more?: boolean } = {}) => {
    const epoch = profileEpoch.current;
    const started = await runOperation('inbox-refresh', 'Inbox refresh', (scope) => client.refreshInbox(options, scope.profile, scope.generation));
    if (started && epoch === profileEpoch.current) await loadInbox().catch(() => undefined);
    return started;
  }, [client, loadInbox, runOperation]);

  const markInboxRead = useCallback(async (row: InboxRow) => {
    const epoch = profileEpoch.current;
    setInbox((current) => current ? { ...current, rows: current.rows.map((item) => item.id === row.id ? { ...item, unread: false } : item) } : current);
    const started = await runOperation(`inbox-read-${row.id}`, 'Mark as read', (scope) => client.markInboxRead(row.id, scope.profile, scope.generation));
    if (!started && epoch === profileEpoch.current) await loadInbox().catch(() => undefined);
    return started;
  }, [client, loadInbox, runOperation]);

  const markAllInboxRead = useCallback(async () => {
    const epoch = profileEpoch.current;
    setInbox((current) => current ? { ...current, rows: current.rows.map((row) => ({ ...row, unread: false })) } : current);
    const started = await runOperation('inbox-read-all', 'Mark all read', (scope) => client.markAllInboxRead(scope.profile, scope.generation));
    if (!started && epoch === profileEpoch.current) await loadInbox().catch(() => undefined);
    return started;
  }, [client, loadInbox, runOperation]);

  const addInboxReview = useCallback(async (row: InboxRow) => {
    const epoch = profileEpoch.current;
    const started = await runOperation(`inbox-add-${row.id}`, 'Add to review queue', (scope) => client.addInboxReview(row.id, scope.profile, scope.generation));
    if (started && epoch === profileEpoch.current) void loadRows().catch(() => undefined);
    return started;
  }, [client, loadRows, runOperation]);

  const copyToProfile = useCallback((keys: PrKey[], target: string) => runOperation('copy-profile', 'Copy to profile', async (scope) => {
    const uniqueKeys = keys.filter((key, index) => keys.findIndex((candidate) => samePr(candidate, key)) === index);
    if (!uniqueKeys.length) throw new Error('No pull requests selected');
    let status = 202;
    for (let offset = 0; offset < uniqueKeys.length; offset += 100) {
      status = await client.copyPrsToProfile(uniqueKeys.slice(offset, offset + 100), target, scope.profile, scope.generation);
    }
    return status;
  }), [client, runOperation]);

  const deletePrs = useCallback(async (keys: PrKey[]): Promise<boolean> => {
    const epoch = profileEpoch.current;
    const scope = mutationScope();
    const uniqueKeys = keys.filter((key, index) => keys.findIndex((candidate) => samePr(candidate, key)) === index);
    const token = scope.generation === null ? null : beginPending('delete-prs', epoch);
    if (!uniqueKeys.length || token === null) {
      if (token !== null) endPending('delete-prs', token, epoch);
      return false;
    }
    try {
      let deleted = 0;
      for (let offset = 0; offset < uniqueKeys.length; offset += 100) {
        const result = await client.deletePrs(uniqueKeys.slice(offset, offset + 100), scope.profile, scope.generation);
        deleted += result.deleted;
      }
      if (epoch !== profileEpoch.current) return false;
      setRows((current) => current.filter((row) => !uniqueKeys.some((key) => samePr(key, row))));
      if (selectedRef.current && uniqueKeys.some((key) => samePr(key, selectedRef.current))) closeDetail();
      if (previewRef.current?.key && uniqueKeys.some((key) => samePr(key, previewRef.current?.key))) closeInboxPreview();
      addToast('success', `Deleted ${deleted} pull request${deleted === 1 ? '' : 's'}`, undefined, epoch);
      return true;
    } catch (error) {
      if (recoverMutationError(error, epoch)) return false;
      if (epoch === profileEpoch.current) addToast('error', 'Delete failed', messageFor(error), epoch);
      return false;
    } finally {
      endPending('delete-prs', token, epoch);
    }
  }, [addToast, beginPending, client, closeDetail, closeInboxPreview, endPending, mutationScope, recoverMutationError]);

  const reviewDraft = useCallback((key: PrKey, runId?: string | null, headSha?: string): ReviewComposerDraft => {
    return reviewDrafts[reviewDraftKey(key, runId, headSha)] ?? emptyReviewDraft();
  }, [reviewDrafts]);

  const updateReviewDraft = useCallback((key: PrKey, runId: string | null | undefined, draft: ReviewComposerDraft, headSha?: string) => {
    setReviewDrafts((current) => ({ ...current, [reviewDraftKey(key, runId, headSha)]: draft }));
  }, []);

  const notify = useCallback((tone: ToastMessage['tone'], title: string, message?: string) => {
    addToast(tone, title, message);
  }, [addToast]);

  const rowsView = useMemo(() => {
    if (rowsError) return failedView('rows', rowsError, rows.length > 0);
    if (rowsLoading) return loadingView(rows.length > 0);
    return { ...readyView(rows.length > 0), stale: rows.length > 0 && connection !== 'connected' };
  }, [connection, rows.length, rowsError, rowsLoading]);

  const inboxView = useMemo(() => {
    if (inboxError) return failedView('inbox', inboxError, Boolean(inbox?.rows.length));
    if (inboxLoading) return loadingView(Boolean(inbox?.rows.length));
    return { ...readyView(Boolean(inbox?.rows.length)), stale: Boolean(inbox?.rows.length) && connection !== 'connected' };
  }, [connection, inbox?.rows.length, inboxError, inboxLoading]);

  const currentReviewError = selected && detail && samePr(detail.key, selected)
    ? reviewErrors[reviewErrorKey(selected, detail.data.review.run?.id)] ?? null
    : null;

  return {
    session,
    loginError,
    bootstrap,
    rows,
    rowsLoading,
    rowsError,
    rowsView,
    inbox,
    inboxLoading,
    inboxError,
    inboxView,
    selected,
    detail: detail && selected && samePr(detail.key, selected) ? detail.data : null,
    detailLoading,
    detailError,
    reviewError: currentReviewError,
    preview,
    previewDetail,
    previewLoading,
    previewError,
    pending,
    connection,
    toasts,
    profileRevision,
    login,
    logout,
    retrySession,
    selectPr,
    closeDetail,
    selectInboxPreview,
    closeInboxPreview,
    refreshInboxPreview,
    loadBootstrap,
    loadDetail,
    loadInbox,
    loadRows,
    loadReview,
    reviewDraft,
    updateReviewDraft,
    sendReviewInteraction,
    retryReviewInteraction,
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
    copyToProfile,
    deletePrs,
    notify,
    dismissToast,
  };
}
