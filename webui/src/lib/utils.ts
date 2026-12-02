import type { Assignee, CheckRun, FlexibleList, InboxRow, PrKey, PrRow, Review } from '../types';

export type GroupMode = 'repo' | 'status' | 'priority';
export type SortMode =
  | 'priority'
  | 'number'
  | 'title'
  | 'author'
  | 'assignees'
  | 'turn'
  | 'review'
  | 'ci'
  | 'size'
  | 'changes'
  | 'importance'
  | 'score'
  | 'updated';
export type SortDirection = 'asc' | 'desc';

export interface PrFilters {
  search: string;
  highScoreOnly: boolean;
}

export interface PrGroup {
  key: string;
  label: string;
  rows: PrRow[];
}

export function prId(key: PrKey): string {
  return `${key.repo}#${key.number}`;
}

export function samePr(a: PrKey | null | undefined, b: PrKey | null | undefined): boolean {
  return Boolean(a && b && a.repo === b.repo && Number(a.number) === Number(b.number));
}

export function parseFlexibleList(value: FlexibleList | undefined): Array<string | Assignee> {
  if (Array.isArray(value)) return value;
  if (typeof value !== 'string' || !value.trim()) return [];
  try {
    const parsed: unknown = JSON.parse(value);
    if (Array.isArray(parsed)) return parsed.filter((item): item is string | Assignee => {
      return typeof item === 'string' || Boolean(item && typeof item === 'object');
    });
  } catch {
    return value.split(',').map((item) => item.trim()).filter(Boolean);
  }
  return [value];
}

export function personName(value: string | Assignee): string {
  return typeof value === 'string' ? value : value.login ?? value.name ?? 'Unknown';
}

export const HIGH_QUALITY_THRESHOLD = 8;
export const PRIORITIES = [0, 1, 2, 3] as const;

export function isFlagSet(value: boolean | number | null | undefined): boolean {
  return value === true || value === 1;
}

function finiteMetric(value: number | null | undefined): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

export function qualityScore(row: PrRow): number | null {
  return finiteMetric(row.score);
}

export function importanceScore(row: PrRow): number | null {
  return finiteMetric(row.importance_score);
}

export function formatMetric(value: number | null | undefined): string {
  const metric = finiteMetric(value);
  return metric === null ? '—' : metric.toFixed(1);
}

export function filterPrs(rows: PrRow[], filters: PrFilters): PrRow[] {
  const query = filters.search.trim().replace(/^#/, '').toLocaleLowerCase();
  return rows.filter((row) => {
    const quality = qualityScore(row);
    if (filters.highScoreOnly && (quality === null || quality < HIGH_QUALITY_THRESHOLD)) return false;
    if (!query) return true;
    const organizations = parseFlexibleList(row.author_orgs).map(personName).join(' ');
    const assignees = parseFlexibleList(row.assignees).map(personName).join(' ');
    const haystack = [
      row.repo,
      prId(row),
      row.number,
      row.title,
      row.author,
      assignees,
      row.status,
      row.role,
      row.turn,
      row.source,
      organizations,
      Array.isArray(row.tags) ? row.tags.join(' ') : row.tags,
    ].join(' ').toLocaleLowerCase();
    return haystack.includes(query);
  });
}

function compareText(a: string, b: string, direction: SortDirection): number {
  const result = a.toLocaleLowerCase().localeCompare(b.toLocaleLowerCase());
  return direction === 'asc' ? result : -result;
}

function compareNumber(a: number, b: number, direction: SortDirection): number {
  const result = a - b;
  return direction === 'asc' ? result : -result;
}

function compareOptionalScore(a: number | null, b: number | null, direction: SortDirection): number {
  if (a === null || b === null) {
    if (a === b) return 0;
    return a === null ? 1 : -1;
  }
  return compareNumber(a, b, direction);
}

function assigneeText(row: PrRow): string {
  return parseFlexibleList(row.assignees).map(personName).join(',');
}

function checkRank(value: string | null): number {
  if (value === 'failure') return 0;
  if (value === 'pending') return 1;
  if (value === 'success') return 3;
  return 2;
}

function sizeRank(value: string): number {
  return ({ XS: 0, S: 1, M: 2, L: 3, XL: 4 } as Record<string, number>)[value] ?? 2;
}

export function defaultSortDirection(mode: SortMode): SortDirection {
  return ['priority', 'changes', 'importance', 'score', 'updated'].includes(mode) ? 'desc' : 'asc';
}

export function sortPrs(rows: PrRow[], mode: SortMode, direction: SortDirection = defaultSortDirection(mode)): PrRow[] {
  return [...rows].sort((a, b) => {
    let difference = 0;
    switch (mode) {
      case 'priority': difference = compareNumber(a.priority, b.priority, direction); break;
      case 'number': difference = compareNumber(a.number, b.number, direction); break;
      case 'title': difference = compareText(a.title, b.title, direction); break;
      case 'author': difference = compareText(a.author, b.author, direction); break;
      case 'assignees': difference = compareText(assigneeText(a), assigneeText(b), direction); break;
      case 'turn': difference = compareText(a.turn, b.turn, direction); break;
      case 'review': difference = compareText(a.review_decision ?? '', b.review_decision ?? '', direction); break;
      case 'ci': difference = compareNumber(checkRank(a.ci_status), checkRank(b.ci_status), direction); break;
      case 'size': difference = compareNumber(sizeRank(a.size_label), sizeRank(b.size_label), direction); break;
      case 'changes': difference = compareNumber(a.additions + a.deletions, b.additions + b.deletions, direction); break;
      case 'importance': difference = compareOptionalScore(importanceScore(a), importanceScore(b), direction); break;
      case 'score': difference = compareOptionalScore(qualityScore(a), qualityScore(b), direction); break;
      case 'updated': difference = compareText(a.updated_at, b.updated_at, direction); break;
    }
    if (difference !== 0) return difference;
    return a.repo.localeCompare(b.repo) || a.number - b.number;
  });
}

const statusGroups: Array<{ key: string; label: string; includes: (row: PrRow) => boolean }> = [
  { key: 'pinned', label: 'Pinned', includes: (row) => isFlagSet(row.pinned) },
  { key: 'board', label: 'Board', includes: (row) => !isFlagSet(row.pinned) && isFlagSet(row.on_board) },
  { key: 'needs-review', label: 'To Review', includes: (row) => !isFlagSet(row.pinned) && !isFlagSet(row.on_board) && row.status === 'pending' },
  { key: 'reviewed', label: 'Reviewed', includes: (row) => !isFlagSet(row.pinned) && !isFlagSet(row.on_board) && (row.status === 'reviewed' || row.status === 'failed') },
  { key: 'rejected', label: 'Rejected', includes: (row) => !isFlagSet(row.pinned) && !isFlagSet(row.on_board) && row.status === 'rejected' },
  { key: 'closed', label: 'Merged / Closed', includes: (row) => !isFlagSet(row.pinned) && !isFlagSet(row.on_board) && (row.status === 'merged' || row.status === 'closed') },
];

export function priorityLabel(priority: number): string {
  if (priority === 1) return 'P0';
  if (priority === 2) return 'P1';
  if (priority === 3) return 'P2';
  return '—';
}

export function priorityDescription(priority: number): string {
  if (priority === 0) return 'Priority: Clear';
  if (priority === 1) return 'P0 · most urgent';
  return priorityLabel(priority);
}

function priorityGroupLabel(priority: number): string {
  return priorityLabel(priority);
}

export function groupPrs(
  rows: PrRow[],
  mode: GroupMode,
  sortMode: SortMode = 'updated',
  direction: SortDirection = defaultSortDirection(sortMode),
): PrGroup[] {
  if (mode === 'status') {
    return statusGroups.map((group) => ({
      key: group.key,
      label: group.label,
      rows: sortPrs(rows.filter(group.includes), sortMode, direction),
    })).filter((group) => group.rows.length > 0);
  }
  const groups = new Map<string, PrRow[]>();
  for (const row of rows) {
    const key = mode === 'repo' ? row.repo : priorityGroupLabel(row.priority);
    const group = groups.get(key) ?? [];
    group.push(row);
    groups.set(key, group);
  }
  return [...groups.entries()]
    .map(([key, groupRows]) => ({ key, label: key, rows: sortPrs(groupRows, sortMode, direction) }))
    .sort((a, b) => {
      if (mode === 'priority') return a.rows[0]!.priority - b.rows[0]!.priority;
      return a.label.localeCompare(b.label);
    });
}

export function timestamp(value: string | number | undefined): number {
  if (typeof value === 'number') return value > 10_000_000_000 ? value : value * 1000;
  if (!value) return 0;
  const numeric = Number(value);
  if (Number.isFinite(numeric) && value.trim() !== '') return timestamp(numeric);
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

export function formatRelativeTime(value: string | number | undefined, now = Date.now()): string {
  if (value === undefined || value === '') return '—';
  const time = timestamp(value);
  if (!time) return String(value);
  const minutes = Math.max(0, Math.floor((now - time) / 60_000));
  if (minutes < 60) return `${minutes}m`;
  if (minutes < 24 * 60) return `${Math.floor(minutes / 60)}h`;
  if (minutes < 60 * 24 * 60) return `${Math.floor(minutes / (24 * 60))}d`;
  if (minutes < 365 * 24 * 60) return `${Math.floor(minutes / (30 * 24 * 60))}mo`;
  return `${Math.floor(minutes / (365 * 24 * 60))}y`;
}

export function formatDateTime(value: string | number | undefined): string {
  if (value === undefined || value === '') return 'Not recorded';
  const time = timestamp(value);
  if (!time) return String(value);
  return new Intl.DateTimeFormat('en', {
    dateStyle: 'medium',
    timeStyle: 'short',
  }).format(time);
}

export function conversationTime(item: { time: string; timestamp?: string; raw_time?: string }): string {
  const raw = item.raw_time || item.timestamp;
  return raw ? formatRelativeTime(raw) : item.time || '—';
}

export function safeExternalUrl(value: string | undefined): string | undefined {
  if (!value) return undefined;
  try {
    const url = new URL(value);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : undefined;
  } catch {
    return undefined;
  }
}

export function formatCompactNumber(value: number): string {
  return new Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 1 }).format(value || 0);
}

export type ScoreTone = 'excellent' | 'high' | 'medium' | 'low' | 'poor';

export function scoreTone(score: number): ScoreTone {
  if (score >= 9) return 'excellent';
  if (score >= HIGH_QUALITY_THRESHOLD) return 'high';
  if (score >= 7) return 'medium';
  if (score >= 6) return 'low';
  return 'poor';
}

export function scorePercent(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.max(0, Math.min(100, value / 10 * 100));
}

export const CURRENT_QUALITY_SCORING_VERSION = '2026-11-29.1';

export function isLegacyReview(review: Review): boolean {
  if (!review.has) return false;
  if (review.legacy_score !== null && review.legacy_score !== undefined) return review.legacy_score;
  return Boolean(review.scoring_version && review.scoring_version !== CURRENT_QUALITY_SCORING_VERSION);
}

export type NormalizedCheckState = 'success' | 'failure' | 'pending';

export function normalizeCheckState(check: CheckRun): NormalizedCheckState {
  if (check.normalized === 'success' || check.normalized === 'failure' || check.normalized === 'pending') return check.normalized;
  const status = String(check.status ?? '').toLowerCase();
  const conclusion = String(check.conclusion || check.state || '').toLowerCase();
  if (['failure', 'failed', 'error', 'timed_out', 'cancelled', 'action_required'].includes(conclusion)) return 'failure';
  if (['success', 'passed', 'neutral', 'skipped'].includes(conclusion)) return 'success';
  if (conclusion === 'pending' && !status) return 'pending';
  if (conclusion === 'failure' || conclusion === 'error') return 'failure';
  if (conclusion === 'success') return 'success';
  return 'pending';
}

export function notificationPrKey(row: InboxRow): PrKey | null {
  if (row.kind !== 'PullRequest' || !row.repo) return null;
  const match = /\/pull\/(\d+)(?:[/?#]|$)/.exec(row.url);
  if (!match) return null;
  const number = Number(match[1]);
  return Number.isSafeInteger(number) && number > 0 ? { repo: row.repo, number } : null;
}

export function notificationPreviewKey(row: InboxRow): PrKey | null {
  if (!row.repo || !/^\d+$/.test(String(row.id))) return null;
  if (typeof row.number === 'number' && Number.isSafeInteger(row.number) && row.number > 0) return { repo: row.repo, number: row.number };
  const match = /\/(?:pull|issues)\/(\d+)(?:[/?#]|$)/.exec(row.url);
  if (!match) return null;
  const number = Number(match[1]);
  return Number.isSafeInteger(number) && number > 0 ? { repo: row.repo, number } : null;
}

export function reviewActivity(row: PrRow): number {
  if (!row.extras_detail) return 0;
  try {
    const extras: unknown = JSON.parse(row.extras_detail);
    if (extras && typeof extras === 'object' && Array.isArray((extras as { reviews?: unknown }).reviews)) {
      return (extras as { reviews: unknown[] }).reviews.length;
    }
  } catch {
    return 0;
  }
  return 0;
}
