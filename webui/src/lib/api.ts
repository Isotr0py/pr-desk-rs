import type {
  Bootstrap,
  CheckRun,
  ConversationItem,
  DiffChunk,
  Importance,
  InboxPage,
  NotificationPreview,
  PrChanges,
  PrDetail,
  PrFile,
  PrKey,
  PrRow,
  Review,
  ReviewBundle,
  ReviewInteractionRequest,
  ReviewInteractionResult,
  ReviewMarkdown,
  ReviewMessage,
} from '../types';

const API_ROOT = '/api/v1';

export class ApiError extends Error {
  readonly status: number;
  readonly payload: unknown;
  readonly code: string | null;

  constructor(status: number, message: string, payload?: unknown) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.payload = payload;
    this.code = payload && typeof payload === 'object' && typeof (payload as { code?: unknown }).code === 'string'
      ? (payload as { code: string }).code
      : null;
  }
}

export function isProfileMismatch(error: unknown): boolean {
  if (!(error instanceof ApiError)) return false;
  if (error.code === 'profile_mismatch' || error.code === 'profile_changed' || error.code === 'generation_mismatch') return true;
  return error.status === 409 && /profile.*(?:mismatch|changed)/i.test(error.message);
}

interface ApiResult<T> {
  data: T;
  status: number;
}

type RequestOptions = Omit<RequestInit, 'body'> & { body?: unknown; profile?: string; generation?: number | null };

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
  const value = values.find((candidate) => candidate !== undefined && candidate !== null);
  return value === true || value === 1 || value === 'true' || value === '1';
}

function numberValue(value: unknown, fallback = 0): number {
  const number = Number(value);
  return Number.isFinite(number) ? number : fallback;
}

function nullableNumber(value: unknown): number | null {
  return value === null || value === undefined || value === '' ? null : numberValue(value);
}

function normalizePrRow(payload: unknown): PrRow {
  const row = record(payload);
  const number = numberValue(row.number);
  const repo = textValue(row.repo);
  return {
    repo,
    number,
    title: textValue(row.title) || `${repo} #${number}`,
    author: textValue(row.author),
    url: textValue(row.url),
    status: textValue(row.status, 'pending'),
    tags: Array.isArray(row.tags) ? row.tags as string[] : textValue(row.tags),
    role: textValue(row.role),
    on_board: row.on_board as PrRow['on_board'],
    priority: numberValue(row.priority),
    pinned: row.pinned as PrRow['pinned'],
    ci_status: row.ci_status === null || row.ci_status === undefined ? null : textValue(row.ci_status),
    review_decision: row.review_decision === null || row.review_decision === undefined ? null : textValue(row.review_decision),
    turn: textValue(row.turn),
    updated_at: textValue(row.updated_at),
    source: textValue(row.source),
    author_orgs: row.author_orgs as PrRow['author_orgs'],
    assignees: row.assignees as PrRow['assignees'],
    score: nullableNumber(row.score),
    size_label: textValue(row.size_label),
    additions: numberValue(row.additions),
    deletions: numberValue(row.deletions),
    importance_score: nullableNumber(row.importance_score),
    head_sha: textValue(row.head_sha),
    recent_commits: row.recent_commits === null || row.recent_commits === undefined ? null : textValue(row.recent_commits),
    extras_detail: row.extras_detail === null || row.extras_detail === undefined ? null : textValue(row.extras_detail),
    review_head_sha: row.review_head_sha === null || row.review_head_sha === undefined ? null : textValue(row.review_head_sha),
    scoring_version: row.scoring_version === null || row.scoring_version === undefined ? null : textValue(row.scoring_version),
    priority_label: textValue(row.priority_label) || undefined,
  };
}

function normalizeDetail(payload: unknown): PrDetail {
  const detail = record(payload);
  const importance = record(detail.importance);
  const review = record(detail.review);
  const normalizedImportance: Importance = {
    score: nullableNumber(importance.score),
    factors: Array.isArray(importance.factors) ? importance.factors as Importance['factors'] : [],
    method: textValue(importance.method),
    version: textValue(importance.version),
    updated_at: textValue(importance.updated_at),
  };
  const normalizedReview: Review = {
    has: booleanValue(review.has),
    score: nullableNumber(review.score),
    dimensions: Array.isArray(review.dimensions) ? review.dimensions as Review['dimensions'] : [],
    summary: textValue(review.summary),
    size_line: textValue(review.size_line),
    flagged: Array.isArray(review.flagged) ? review.flagged.map(String) : [],
    reviewed_at: textValue(review.reviewed_at),
    comments: Array.isArray(review.comments) ? review.comments as Review['comments'] : [],
    head_sha: textValue(review.head_sha),
    scoring_version: textValue(review.scoring_version),
    stale_head: booleanValue(review.stale_head),
    legacy_score: review.legacy_score === null || review.legacy_score === undefined ? null : booleanValue(review.legacy_score),
    run: review.run ? review.run as Review['run'] : null,
    report_run_id: review.report_run_id === null ? null : textValue(review.report_run_id) || (review.report && review.run ? textValue(record(review.run).id) || null : null),
    report: review.report ? review.report as Review['report'] : null,
    activity: Array.isArray(review.activity) ? review.activity as Review['activity'] : [],
    discussion: Array.isArray(review.discussion) ? review.discussion as Review['discussion'] : [],
    stale: booleanValue(review.stale),
    read_only: booleanValue(review.read_only),
  };
  return {
    repo: textValue(detail.repo),
    number: numberValue(detail.number),
    title: textValue(detail.title),
    author: textValue(detail.author),
    url: textValue(detail.url),
    state: textValue(detail.state),
    status: detail.status === undefined ? undefined : textValue(detail.status),
    ci: textValue(detail.ci),
    updated: textValue(detail.updated),
    updated_at: textValue(detail.updated_at),
    priority: numberValue(detail.priority),
    pinned: booleanValue(detail.pinned),
    on_board: booleanValue(detail.on_board),
    convo: Array.isArray(detail.convo) ? detail.convo as ConversationItem[] : [],
    checks: Array.isArray(detail.checks) ? detail.checks as CheckRun[] : [],
    files: Array.isArray(detail.files) ? detail.files as PrFile[] : [],
    importance: normalizedImportance,
    review: normalizedReview,
    review_status: textValue(detail.review_status),
    review_progress: textValue(detail.review_progress),
    review_started_at: detail.review_started_at === null || detail.review_started_at === undefined ? null : textValue(detail.review_started_at),
    head_sha: textValue(detail.head_sha),
    has_diff: booleanValue(detail.has_diff),
    priority_label: textValue(detail.priority_label) || undefined,
    view: detail.view as PrDetail['view'],
    sections: detail.sections as PrDetail['sections'],
  };
}

export function avatarResourcePath(kind: 'user' | 'org', name: string): string {
  const encodedName = Array.from(name, (character) => {
    try {
      return encodeURIComponent(character);
    } catch {
      return encodeURIComponent('\uFFFD');
    }
  }).join('');
  return `${API_ROOT}/avatars/${kind}/${encodedName}`;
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
      number: row.number === null || row.number === undefined ? null : numberValue(row.number),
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
    view: body.view as InboxPage['view'],
  };
}

export function prResourcePath(key: PrKey): string {
  return `${API_ROOT}/prs/${encodeRepo(key.repo)}/${key.number}`;
}

function normalizeReviewBundle(payload: unknown): ReviewBundle {
  const body = record(payload);
  const reportRunId = body.report_run_id;
  return {
    run: body.run ? body.run as ReviewBundle['run'] : null,
    ...(reportRunId !== undefined ? { report_run_id: reportRunId === null ? null : textValue(reportRunId) } : {}),
    report: body.report ? body.report as ReviewBundle['report'] : null,
    activity: Array.isArray(body.activity) ? body.activity as ReviewBundle['activity'] : [],
    messages: Array.isArray(body.messages) ? body.messages as ReviewMessage[] : [],
    stale: booleanValue(body.stale),
    read_only: booleanValue(body.read_only),
  };
}

export class ApiClient {
  constructor(private readonly onUnauthorized: () => void = () => undefined) {}

  private async requestResult<T>(path: string, options: RequestOptions = {}): Promise<ApiResult<T>> {
    const { body, headers: suppliedHeaders, profile, generation, ...rest } = options;
    const headers = new Headers(suppliedHeaders);
    headers.set('Accept', 'application/json');
    if (profile) headers.set('x-pr-desk-profile', profile);
    if (generation !== undefined && generation !== null) headers.set('x-pr-desk-generation', String(generation));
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

  async prs(): Promise<PrRow[]> {
    const rows = await this.request<unknown[]>('/prs');
    return Array.isArray(rows) ? rows.map(normalizePrRow) : [];
  }

  async pr(key: PrKey): Promise<PrDetail> {
    return normalizeDetail(await this.request<unknown>(prResourcePath(key).slice(API_ROOT.length)));
  }

  refreshPr(key: PrKey, profile?: string, generation?: number | null): Promise<number> {
    return this.operation(prResourcePath(key).slice(API_ROOT.length) + '/refresh', undefined, profile, generation);
  }

  diff(key: PrKey, fileIndex: number, offset = 0, limit = 500): Promise<DiffChunk> {
    const safeLimit = Math.max(1, Math.min(1000, limit));
    const query = new URLSearchParams({ offset: String(Math.max(0, offset)), limit: String(safeLimit) });
    return this.request<DiffChunk>(`${prResourcePath(key).slice(API_ROOT.length)}/diff/${fileIndex}?${query}`);
  }

  patchPr(key: PrKey, changes: PrChanges, profile?: string, generation?: number | null): Promise<PrRow | { ok: true }> {
    return this.request<PrRow | { ok: true }>(prResourcePath(key).slice(API_ROOT.length), {
      method: 'PATCH',
      body: changes,
      profile,
      generation,
    });
  }

  patchPrs(keys: PrKey[], changes: PrChanges, profile?: string, generation?: number | null): Promise<unknown> {
    return this.request('/prs', { method: 'PATCH', body: { keys, changes }, profile, generation });
  }

  importPr(url: string, profile?: string, generation?: number | null): Promise<number> {
    return this.operation('/prs/import', { url }, profile, generation);
  }

  reviewPr(key: PrKey, profile?: string, generation?: number | null): Promise<number> {
    return this.operation(prResourcePath(key).slice(API_ROOT.length) + '/review', undefined, profile, generation);
  }

  async reviewRun(key: PrKey, profile?: string, generation?: number | null): Promise<ReviewBundle> {
    return normalizeReviewBundle(await this.request<unknown>(`${prResourcePath(key).slice(API_ROOT.length)}/review/run`, { profile, generation }));
  }

  reviewMessages(key: PrKey, profile?: string, generation?: number | null): Promise<ReviewMessage[]> {
    return this.request<ReviewMessage[]>(`${prResourcePath(key).slice(API_ROOT.length)}/review/messages`, { profile, generation });
  }

  reviewInteraction(key: PrKey, interaction: ReviewInteractionRequest, profile?: string, generation?: number | null): Promise<ReviewInteractionResult> {
    return this.request<ReviewInteractionResult>(`${prResourcePath(key).slice(API_ROOT.length)}/review/interactions`, {
      method: 'POST',
      body: interaction,
      profile,
      generation,
    });
  }

  reviewMarkdown(key: PrKey): Promise<ReviewMarkdown> {
    return this.request<ReviewMarkdown>(`${prResourcePath(key).slice(API_ROOT.length)}/review/markdown`);
  }

  copyPrsToProfile(keys: PrKey[], target: string, profile?: string, generation?: number | null): Promise<number> {
    return this.operation('/prs/copy-profile', { keys, target }, profile, generation);
  }

  deletePrs(keys: PrKey[], profile?: string, generation?: number | null): Promise<{ deleted: number }> {
    return this.request<{ deleted: number }>('/prs', { method: 'DELETE', body: { keys }, profile, generation });
  }

  refresh(profile?: string, generation?: number | null): Promise<number> {
    return this.operation('/refresh', undefined, profile, generation);
  }

  sync(profile?: string, generation?: number | null): Promise<number> {
    return this.operation('/sync', undefined, profile, generation);
  }

  syncAssigned(profile?: string, generation?: number | null): Promise<number> {
    return this.operation('/sync-assigned', undefined, profile, generation);
  }

  setProfile(name: string, profile?: string, generation?: number | null): Promise<number> {
    return this.operation('/profile', { name }, profile, generation);
  }

  async inbox(): Promise<InboxPage> {
    return normalizeInbox(await this.request<unknown>('/inbox'));
  }

  refreshInbox(options: { all?: boolean; more?: boolean } = {}, profile?: string, generation?: number | null): Promise<number> {
    return this.operation('/inbox/refresh', options, profile, generation);
  }

  markInboxRead(id: string | number, profile?: string, generation?: number | null): Promise<number> {
    return this.operation(`/inbox/${encodeURIComponent(String(id))}/read`, undefined, profile, generation);
  }

  markAllInboxRead(profile?: string, generation?: number | null): Promise<number> {
    return this.operation('/inbox/read-all', undefined, profile, generation);
  }

  addInboxReview(id: string | number, profile?: string, generation?: number | null): Promise<number> {
    return this.operation(`/inbox/${encodeURIComponent(String(id))}/add-review`, undefined, profile, generation);
  }

  notificationPreview(id: string | number): Promise<NotificationPreview> {
    return this.request<NotificationPreview>(`/inbox/${encodeURIComponent(String(id))}/preview`);
  }

  requestNotificationPreview(id: string | number, profile?: string, generation?: number | null): Promise<NotificationPreview> {
    return this.request<NotificationPreview>(`/inbox/${encodeURIComponent(String(id))}/preview`, { method: 'POST', profile, generation });
  }

  private async operation(path: string, body?: unknown, profile?: string, generation?: number | null): Promise<number> {
    return (await this.requestResult<unknown>(path, { method: 'POST', body, profile, generation })).status;
  }
}

export const api = new ApiClient(() => {
  window.dispatchEvent(new Event('prdesk:unauthorized'));
});
