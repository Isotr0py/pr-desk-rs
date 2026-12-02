import { ApiClient, ApiError } from './api';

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
});
