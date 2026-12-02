import type { Bootstrap, InboxPage, PrDetail, PrRow, Review } from '../types';
import sharedDetailFixture from './fixtures/workbench-detail.json';

export function makeRow(overrides: Partial<PrRow> = {}): PrRow {
  return {
    repo: 'acme/orbit',
    number: 42,
    title: 'Improve review routing',
    author: 'octocat',
    url: 'https://github.com/acme/orbit/pull/42',
    status: 'pending',
    tags: ['frontend'],
    role: 'reviewer',
    on_board: false,
    priority: 2,
    pinned: false,
    ci_status: 'success',
    review_decision: 'pending',
    turn: 'reviewer',
    updated_at: '2026-12-01T10:00:00Z',
    source: 'sync',
    author_orgs: '["acme"]',
    assignees: [{ login: 'hubot' }],
    score: 8.5,
    size_label: 'M',
    additions: 120,
    deletions: 30,
    importance_score: 7.2,
    head_sha: 'head-1',
    ...overrides,
  };
}

export function makeDetail(overrides: Partial<PrDetail> = {}): PrDetail {
  return {
    repo: 'acme/orbit',
    number: 42,
    title: 'Improve review routing',
    author: 'octocat',
    url: 'https://github.com/acme/orbit/pull/42',
    state: 'open',
    ci: 'success',
    updated: '2026-12-01T10:00:00Z',
    updated_at: '2026-12-01T10:00:00Z',
    priority: 2,
    pinned: false,
    on_board: false,
    convo: [],
    checks: [],
    files: [],
    importance: { score: 7.2, factors: [], method: 'rules', version: '1', updated_at: '2026-12-01T10:00:00Z' },
    review: { has: false, score: 0, dimensions: [], summary: '', size_line: '', flagged: [], reviewed_at: '', comments: [], head_sha: 'head-1', scoring_version: '1' },
    review_status: '',
    review_progress: '',
    head_sha: 'head-1',
    has_diff: false,
    ...overrides,
  };
}

export function makeRichReview(overrides: Partial<Review> = {}): Review {
  const review = structuredClone(sharedDetailFixture.review) as Review;
  return { report_run_id: review.run?.id ?? null, ...review, ...overrides };
}

export function makeBootstrap(overrides: Partial<Bootstrap> = {}): Bootstrap {
  return {
    language: 'en',
    active_profile: 'default',
    generation: 1,
    profiles: ['default'],
    total: 1,
    rate_limit: 4500,
    gh_refreshing: false,
    sync_inflight: false,
    assigned_sync_inflight: false,
    kimi_enabled: true,
    version: '1.0.0',
    repos_count: 1,
    sync_enabled: true,
    ...overrides,
  };
}

export function makeInbox(overrides: Partial<InboxPage> = {}): InboxPage {
  return {
    rows: [],
    has_more: false,
    page: 1,
    loading: false,
    all: false,
    ...overrides,
  };
}
