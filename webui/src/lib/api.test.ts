import { ApiClient, ApiError, avatarResourcePath, isProfileMismatch } from './api';
import { isLegacyReview } from './utils';

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

describe('ApiClient', () => {
  it('creates an HttpOnly-backed session with a bearer token and same-origin credentials', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 204 }));
    vi.stubGlobal('fetch', fetchMock);
    const client = new ApiClient();

    await client.login('secret-token');

    expect(fetchMock).toHaveBeenCalledWith('/api/v1/session', expect.objectContaining({
      method: 'POST',
      credentials: 'same-origin',
    }));
    const headers = fetchMock.mock.calls[0]![1]?.headers as Headers;
    expect(headers.get('Authorization')).toBe('Bearer secret-token');
  });

  it('returns 202 as a successful queued operation', async () => {
    vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 202 })));
    const client = new ApiClient();

    await expect(client.importPr('https://github.com/acme/orbit/pull/42')).resolves.toBe(202);
  });

  it('surfaces structured server errors', async () => {
    vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(jsonResponse({ error: { message: 'Review backend unavailable' } }, 503)));
    const client = new ApiClient();

    const error = await client.prs().catch((reason: unknown) => reason);
    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({ status: 503, message: 'Review backend unavailable' });
  });

  it('surfaces plain-text errors without exposing a generic failure', async () => {
    vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(new Response('Upstream timed out', { status: 502 })));
    const client = new ApiClient();

    await expect(client.sync()).rejects.toMatchObject({ status: 502, message: 'Upstream timed out' });
  });

  it('notifies the session owner exactly once for a 401 response', async () => {
    vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(jsonResponse({ error: 'Unauthorized' }, 401)));
    const unauthorized = vi.fn();
    const client = new ApiClient(unauthorized);

    await expect(client.bootstrap()).rejects.toMatchObject({ status: 401 });
    expect(unauthorized).toHaveBeenCalledTimes(1);
  });

  it('encodes PR and notification identities and clamps diff page size', async () => {
    const fetchMock = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(jsonResponse({ path: 'src/a.ts', lines: [] }))
      .mockResolvedValueOnce(new Response(null, { status: 202 }));
    vi.stubGlobal('fetch', fetchMock);
    const client = new ApiClient();

    await client.diff({ repo: 'owner with space/repository', number: 7 }, 2, -5, 5000);
    await client.markInboxRead('thread/a b');

    expect(fetchMock.mock.calls[0]![0]).toBe('/api/v1/prs/owner%20with%20space/repository/7/diff/2?offset=0&limit=1000');
    expect(fetchMock.mock.calls[1]![0]).toBe('/api/v1/inbox/thread%2Fa%20b/read');
  });

  it('preserves the canonical inbox response and defaults only missing added flags', async () => {
    const row = {
      id: 'n/1',
      repo: 'acme/orbit',
      title: 'Canonical notification',
      state: 'open',
      kind: 'PullRequest',
      reason: 'mention',
      updated_at: '2026-12-01T10:00:00Z',
      unread: true,
      url: 'https://github.com/acme/orbit/pull/1',
    };
    vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(jsonResponse({
      rows: [{ ...row, added: true }, row],
      has_more: true,
      page: 2,
      loading: false,
      all: true,
    })));
    const client = new ApiClient();

    await expect(client.inbox()).resolves.toEqual({
      rows: [{ ...row, added: true }, { ...row, added: false }],
      has_more: true,
      page: 2,
      loading: false,
      all: true,
    });
  });

  it('uses the current review, bulk mutation, preview, and same-origin avatar routes', async () => {
    const preview = { thread_id: '123', repo: 'acme/orbit', number: 42 };
    const fetchMock = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(jsonResponse({ repo: 'acme/orbit', number: 42, head_sha: 'head-1', markdown: '## Review' }))
      .mockResolvedValueOnce(new Response(null, { status: 202 }))
      .mockResolvedValueOnce(jsonResponse({ deleted: 1 }))
      .mockResolvedValueOnce(jsonResponse(preview, 202))
      .mockResolvedValueOnce(jsonResponse(preview));
    vi.stubGlobal('fetch', fetchMock);
    const client = new ApiClient();
    const key = { repo: 'acme/orbit', number: 42 };

    await expect(client.reviewMarkdown(key)).resolves.toMatchObject({ markdown: '## Review' });
    await expect(client.copyPrsToProfile([key], 'backup')).resolves.toBe(202);
    await expect(client.deletePrs([key])).resolves.toEqual({ deleted: 1 });
    await expect(client.requestNotificationPreview('123')).resolves.toMatchObject(preview);
    await expect(client.notificationPreview('123')).resolves.toMatchObject(preview);

    expect(fetchMock.mock.calls.map((call) => [call[0], (call[1]?.method ?? 'GET')])).toEqual([
      ['/api/v1/prs/acme/orbit/42/review/markdown', 'GET'],
      ['/api/v1/prs/copy-profile', 'POST'],
      ['/api/v1/prs', 'DELETE'],
      ['/api/v1/inbox/123/preview', 'POST'],
      ['/api/v1/inbox/123/preview', 'GET'],
    ]);
    expect(fetchMock.mock.calls[1]?.[1]?.body).toBe(JSON.stringify({ keys: [key], target: 'backup' }));
    expect(fetchMock.mock.calls[2]?.[1]?.body).toBe(JSON.stringify({ keys: [key] }));
    expect(avatarResourcePath('org', 'acme')).toBe('/api/v1/avatars/org/acme');
    expect(avatarResourcePath('user', 'octocat')).toBe('/api/v1/avatars/user/octocat');
  });

  it('uses the scoped review run, messages, and idempotent interaction contract', async () => {
    const bundle = { run: null, report: null, activity: [], messages: [], stale: false, read_only: false };
    const message = { id: 9, client_id: 'web-1', content: 'Focus auth' };
    const fetchMock = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(jsonResponse(bundle))
      .mockResolvedValueOnce(jsonResponse([message]))
      .mockResolvedValueOnce(jsonResponse({ accepted: true, idempotent: false, run_id: null, message_id: 9, status: 'queued' }));
    vi.stubGlobal('fetch', fetchMock);
    const client = new ApiClient();
    const key = { repo: 'acme/orbit', number: 42 };
    const interaction = { client_id: 'web-1', text: 'Focus auth', anchor: { hunk_id: 'h0001' }, retry: false };

    await expect(client.reviewRun(key, 'profile-a', 7)).resolves.toEqual(bundle);
    await expect(client.reviewMessages(key, 'profile-a', 7)).resolves.toEqual([message]);
    await expect(client.reviewInteraction(key, interaction, 'profile-a', 7)).resolves.toMatchObject({ accepted: true, message_id: 9 });

    expect(fetchMock.mock.calls.map((call) => [call[0], call[1]?.method ?? 'GET'])).toEqual([
      ['/api/v1/prs/acme/orbit/42/review/run', 'GET'],
      ['/api/v1/prs/acme/orbit/42/review/messages', 'GET'],
      ['/api/v1/prs/acme/orbit/42/review/interactions', 'POST'],
    ]);
    expect(fetchMock.mock.calls[2]?.[1]?.body).toBe(JSON.stringify(interaction));
    for (const call of fetchMock.mock.calls) {
      expect((call[1]?.headers as Headers).get('x-pr-desk-profile')).toBe('profile-a');
      expect((call[1]?.headers as Headers).get('x-pr-desk-generation')).toBe('7');
    }
  });

  it('attaches the initiating profile and generation to every profile-scoped mutation', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 202 }));
    vi.stubGlobal('fetch', fetchMock);
    const client = new ApiClient();
    const key = { repo: 'acme/orbit', number: 42 };

    await client.patchPr(key, { pinned: true }, 'profile-a', 7);
    await client.patchPrs([key], { status: 'reviewed' }, 'profile-a', 7);
    await client.refreshPr(key, 'profile-a', 7);
    await client.importPr('https://github.com/acme/orbit/pull/42', 'profile-a', 7);
    await client.reviewPr(key, 'profile-a', 7);
    await client.copyPrsToProfile([key], 'backup', 'profile-a', 7);
    await client.deletePrs([key], 'profile-a', 7);
    await client.refresh('profile-a', 7);
    await client.sync('profile-a', 7);
    await client.syncAssigned('profile-a', 7);
    await client.setProfile('profile-b', 'profile-a', 7);
    await client.refreshInbox({ all: true }, 'profile-a', 7);
    await client.markInboxRead('123', 'profile-a', 7);
    await client.markAllInboxRead('profile-a', 7);
    await client.addInboxReview('123', 'profile-a', 7);
    await client.requestNotificationPreview('123', 'profile-a', 7);

    expect(fetchMock).toHaveBeenCalledTimes(16);
    for (const call of fetchMock.mock.calls) {
      expect((call[1]?.headers as Headers).get('x-pr-desk-profile')).toBe('profile-a');
      expect((call[1]?.headers as Headers).get('x-pr-desk-generation')).toBe('7');
    }
  });

  it.each([false, true])('normalizes legacy_score boolean %s without numeric coercion or fallback mislabeling', async (legacy) => {
    vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(jsonResponse({
      repo: 'acme/orbit',
      number: 42,
      review: { has: true, score: null, dimensions: [], scoring_version: 'v1', legacy_score: legacy },
    })));
    const detail = await new ApiClient().pr({ repo: 'acme/orbit', number: 42 });

    expect(detail.review.legacy_score).toBe(legacy);
    expect(isLegacyReview(detail.review)).toBe(legacy);
  });

  it('uses profile_mismatch as the current mutation conflict contract', () => {
    expect(isProfileMismatch(new ApiError(409, 'active profile changed; retry the mutation', { code: 'profile_mismatch' }))).toBe(true);
    expect(isProfileMismatch(new ApiError(409, 'mutation scope changed', { code: 'generation_mismatch' }))).toBe(true);
    expect(isProfileMismatch(new ApiError(409, 'operation is already running', { code: 'conflict' }))).toBe(false);
  });

  it('retains compatibility with legacy profile_changed and message-only conflicts', () => {
    expect(isProfileMismatch(new ApiError(409, 'active profile changed; retry the mutation', { code: 'profile_changed' }))).toBe(true);
    expect(isProfileMismatch(new ApiError(409, 'active profile changed', { code: 'conflict' }))).toBe(true);
  });
});
