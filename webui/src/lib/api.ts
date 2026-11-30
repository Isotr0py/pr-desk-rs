import type {
  Bootstrap,
  DiffChunk,
  InboxPage,
  PrChanges,
  PrDetail,
  PrKey,
  PrRow,
} from '../types';

const API_ROOT = '/api/v1';

export class ApiError extends Error {
  readonly status: number;
  readonly payload: unknown;

  constructor(status: number, message: string, payload?: unknown) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.payload = payload;
  }
}

interface ApiResult<T> {
  data: T;
  status: number;
}

type RequestOptions = Omit<RequestInit, 'body'> & { body?: unknown };

function errorMessage(payload: unknown): string | null {
  if (typeof payload === 'string') return payload.trim() || null;
  if (!payload || typeof payload !== 'object') return null;
  const body = payload as Record<string, unknown>;
  for (const key of ['message', 'error', 'detail']) {
    const value = body[key];
    if (typeof value === 'string' && value.trim()) return value;
    if (value && typeof value === 'object') {
      const nested = errorMessage(value);
      if (nested) return nested;
    }
  }
  return null;
}

async function responseBody(response: Response): Promise<unknown> {
  if (response.status === 204) return undefined;
  const text = await response.text();
  if (!text.trim()) return undefined;
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return text;
  }
}

function encodeRepo(repo: string): string {
  return repo.split('/').map(encodeURIComponent).join('/');
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function textValue(...values: unknown[]): string {
  const value = values.find((candidate) => typeof candidate === 'string' || typeof candidate === 'number');
  return value === undefined ? '' : String(value);
}

function booleanValue(...values: unknown[]): boolean {
  const value = values.find((candidate) => typeof candidate === 'boolean' || candidate === 'true' || candidate === 'false');
  return value === true || value === 'true';
}

function normalizeInbox(payload: unknown): InboxPage {
  const body = record(payload);
  const rawRows = Array.isArray(payload) ? payload : Array.isArray(body.rows) ? body.rows : Array.isArray(body.notifications) ? body.notifications : [];
  const rows = rawRows.map((value, index) => {
    const row = record(value);
    const subject = record(row.subject);
    const repository = record(row.repository);
    const id = row.id ?? row.thread_id ?? row.notification_id ?? `notification-${index}`;
    return {
      id: typeof id === 'string' || typeof id === 'number' ? id : `notification-${index}`,
      repo: textValue(row.repo, repository.full_name, row.repository_full_name),
      title: textValue(row.title, subject.title, row.subject_title),
      state: textValue(row.state, subject.state, row.subject_state),
      kind: textValue(row.kind, subject.type, row.type),
      reason: textValue(row.reason, row.subscription_reason),
      updated_at: textValue(row.updated_at, row.updated, row.last_updated),
      unread: booleanValue(row.unread, row.is_unread),
      url: textValue(row.url, row.html_url, subject.html_url, subject.url),
      added: booleanValue(row.added, row.on_board, row.in_review),
    };
  });
  const page = Number(body.page ?? 1);
  return {
    rows,
    has_more: booleanValue(body.has_more, body.hasMore),
    page: Number.isFinite(page) ? page : 1,
    loading: booleanValue(body.loading),
    all: booleanValue(body.all),
  };
}

export function prResourcePath(key: PrKey): string {
  return `${API_ROOT}/prs/${encodeRepo(key.repo)}/${key.number}`;
}

export class ApiClient {
  constructor(private readonly onUnauthorized: () => void = () => undefined) {}

  private async requestResult<T>(path: string, options: RequestOptions = {}): Promise<ApiResult<T>> {
    const { body, headers: suppliedHeaders, ...rest } = options;
    const headers = new Headers(suppliedHeaders);
    headers.set('Accept', 'application/json');
    let requestBody: BodyInit | undefined;
    if (body !== undefined) {
      headers.set('Content-Type', 'application/json');
      requestBody = JSON.stringify(body);
    }

    let response: Response;
    try {
      response = await fetch(`${API_ROOT}${path}`, {
        ...rest,
        headers,
        body: requestBody,
        credentials: 'same-origin',
      });
    } catch (error) {
      throw new ApiError(0, error instanceof Error ? error.message : 'Network request failed');
    }

    const payload = await responseBody(response);
    if (response.status === 401) this.onUnauthorized();
    if (!response.ok) {
      throw new ApiError(
        response.status,
        errorMessage(payload) ?? `Request failed with status ${response.status}`,
        payload,
      );
    }
    return { data: payload as T, status: response.status };
  }

  private async request<T>(path: string, options: RequestOptions = {}): Promise<T> {
    return (await this.requestResult<T>(path, options)).data;
  }

  async login(token: string): Promise<void> {
    await this.requestResult<void>('/session', {
      method: 'POST',
      headers: { Authorization: `Bearer ${token}` },
    });
  }

  async logout(): Promise<void> {
    await this.request<void>('/session', { method: 'DELETE' });
  }

  bootstrap(): Promise<Bootstrap> {
    return this.request<Bootstrap>('/bootstrap');
  }

  prs(): Promise<PrRow[]> {
    return this.request<PrRow[]>('/prs');
  }

  pr(key: PrKey): Promise<PrDetail> {
    return this.request<PrDetail>(prResourcePath(key).slice(API_ROOT.length));
  }

  refreshPr(key: PrKey): Promise<number> {
    return this.operation(prResourcePath(key).slice(API_ROOT.length) + '/refresh');
  }

  diff(key: PrKey, fileIndex: number, offset = 0, limit = 500): Promise<DiffChunk> {
    const safeLimit = Math.max(1, Math.min(1000, limit));
    const query = new URLSearchParams({ offset: String(Math.max(0, offset)), limit: String(safeLimit) });
    return this.request<DiffChunk>(`${prResourcePath(key).slice(API_ROOT.length)}/diff/${fileIndex}?${query}`);
  }

  patchPr(key: PrKey, changes: PrChanges): Promise<PrRow | { ok: true }> {
    return this.request<PrRow | { ok: true }>(prResourcePath(key).slice(API_ROOT.length), {
      method: 'PATCH',
      body: changes,
    });
  }

  patchPrs(keys: PrKey[], changes: PrChanges): Promise<unknown> {
    return this.request('/prs', { method: 'PATCH', body: { keys, changes } });
  }

  importPr(url: string): Promise<number> {
    return this.operation('/prs/import', { url });
  }

  reviewPr(key: PrKey): Promise<number> {
    return this.operation(prResourcePath(key).slice(API_ROOT.length) + '/review');
  }

  refresh(): Promise<number> {
    return this.operation('/refresh');
  }

  sync(): Promise<number> {
    return this.operation('/sync');
  }

  syncAssigned(): Promise<number> {
    return this.operation('/sync-assigned');
  }

  setProfile(name: string): Promise<number> {
    return this.operation('/profile', { name });
  }

  async inbox(): Promise<InboxPage> {
    return normalizeInbox(await this.request<unknown>('/inbox'));
  }

  refreshInbox(options: { all?: boolean; more?: boolean } = {}): Promise<number> {
    return this.operation('/inbox/refresh', options);
  }

  markInboxRead(id: string | number): Promise<number> {
    return this.operation(`/inbox/${encodeURIComponent(String(id))}/read`);
  }

  markAllInboxRead(): Promise<number> {
    return this.operation('/inbox/read-all');
  }

  addInboxReview(id: string | number): Promise<number> {
    return this.operation(`/inbox/${encodeURIComponent(String(id))}/add-review`);
  }

  private async operation(path: string, body?: unknown): Promise<number> {
    return (await this.requestResult<unknown>(path, { method: 'POST', body })).status;
  }
}

export const api = new ApiClient(() => {
  window.dispatchEvent(new Event('prdesk:unauthorized'));
});
