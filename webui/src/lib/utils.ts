import type { Assignee, FlexibleList, PrKey, PrRow } from '../types';

export type GroupMode = 'repo' | 'status' | 'priority';
export type SortMode = 'score' | 'updated' | 'priority' | 'number';
export type PrSortColumn = 'priority' | 'num' | 'title' | 'author' | 'assignees' | 'turn' | 'review' | 'ci' | 'size' | 'changes' | 'importance' | 'score' | 'upd';

export interface PrSort {
  column: PrSortColumn;
  ascending: boolean;
}

export const DEFAULT_PR_SORT: PrSort = { column: 'upd', ascending: false };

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
  return Boolean(a && b && a.repo === b.repo && a.number === b.number);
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
  const query = filters.search.trim().toLocaleLowerCase();
  return rows.filter((row) => {
    const quality = qualityScore(row);
    if (filters.highScoreOnly && (quality === null || quality < HIGH_QUALITY_THRESHOLD)) return false;
    if (!query) return true;
    const organizations = parseFlexibleList(row.author_orgs).map(personName).join(' ');
    const haystack = [
      row.repo,
      prId(row),
      row.number,
      row.title,
      row.author,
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

const defaultSortDirections: Record<PrSortColumn, boolean> = {
  priority: false,
  num: true,
  title: true,
  author: true,
  assignees: true,
  turn: true,
  review: true,
  ci: true,
  size: true,
  changes: false,
  importance: false,
  score: false,
  upd: false,
};

export function nextPrSort(current: PrSort, column: PrSortColumn): PrSort {
  return {
    column,
    ascending: current.column === column ? !current.ascending : defaultSortDirections[column],
  };
}

function directed(difference: number, ascending: boolean): number {
  return ascending ? difference : -difference;
}

function textDifference(a: string, b: string, ascending: boolean): number {
  return directed(a.toLocaleLowerCase().localeCompare(b.toLocaleLowerCase()), ascending);
}

function optionalScoreDifference(a: number | null, b: number | null, ascending: boolean): number {
  if (a === null || b === null) {
    if (a === b) return 0;
    return a === null ? 1 : -1;
  }
  return directed(a - b, ascending);
}

function compareColumn(a: PrRow, b: PrRow, sort: PrSort): number {
  const ascending = sort.ascending;
  switch (sort.column) {
    case 'priority': return directed(a.priority - b.priority, ascending);
    case 'num': return directed(a.number - b.number, ascending);
    case 'title': return textDifference(a.title, b.title, ascending);
    case 'author': return textDifference(a.author, b.author, ascending);
    case 'assignees': return textDifference(parseFlexibleList(a.assignees).map(personName).join(','), parseFlexibleList(b.assignees).map(personName).join(','), ascending);
    case 'turn': return textDifference(a.turn, b.turn, ascending);
    case 'review': return textDifference(a.review_decision ?? '', b.review_decision ?? '', ascending);
    case 'ci': {
      const rank = (row: PrRow) => row.ci_status === 'failure' ? 0 : row.ci_status === 'pending' ? 1 : row.ci_status === 'success' ? 3 : 2;
      return directed(rank(a) - rank(b), ascending);
    }
    case 'size': {
      const rank = (row: PrRow) => ({ XS: 0, S: 1, M: 2, L: 3, XL: 4 } as Record<string, number>)[row.size_label] ?? 2;
      return directed(rank(a) - rank(b), ascending);
    }
    case 'changes': return directed(a.additions + a.deletions - b.additions - b.deletions, ascending);
    case 'importance': return optionalScoreDifference(importanceScore(a), importanceScore(b), ascending);
    case 'score': return optionalScoreDifference(qualityScore(a), qualityScore(b), ascending);
    case 'upd': return directed(timestamp(a.updated_at) - timestamp(b.updated_at), ascending);
  }
}

export function sortPrs(rows: PrRow[], mode: SortMode | PrSort = 'updated'): PrRow[] {
  if (typeof mode !== 'string') return [...rows].sort((a, b) => compareColumn(a, b, mode));

  return [...rows].sort((a, b) => {
    let difference = 0;
    if (mode === 'score') {
      const aQuality = qualityScore(a);
      const bQuality = qualityScore(b);
      if (aQuality === null || bQuality === null) {
        if (aQuality !== bQuality) return aQuality === null ? 1 : -1;
      } else {
        difference = bQuality - aQuality;
      }
      if (difference !== 0) return difference;
    }
    const aPinned = isFlagSet(a.pinned);
    const bPinned = isFlagSet(b.pinned);
    if (aPinned !== bPinned) return aPinned ? -1 : 1;
    if (mode === 'priority') difference = b.priority - a.priority;
    if (mode === 'number') difference = b.number - a.number;
    if (mode === 'updated') difference = timestamp(b.updated_at) - timestamp(a.updated_at);
    if (difference === 0 && mode !== 'updated') difference = timestamp(b.updated_at) - timestamp(a.updated_at);
    if (difference === 0) difference = a.repo.localeCompare(b.repo) || a.number - b.number;
    return difference;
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

export function groupPrs(rows: PrRow[], mode: GroupMode, sortMode: SortMode | PrSort = 'updated'): PrGroup[] {
  if (mode === 'status') {
    return statusGroups.map((group) => ({
      key: group.key,
      label: group.label,
      rows: sortPrs(rows.filter(group.includes), sortMode),
    })).filter((group) => group.rows.length > 0);
  }
  const groups = new Map<string, PrRow[]>();
  for (const row of rows) {
    const key = mode === 'repo' ? row.repo : priorityLabel(row.priority);
    const group = groups.get(key) ?? [];
    group.push(row);
    groups.set(key, group);
  }
  return [...groups.entries()]
    .map(([key, groupRows]) => ({ key, label: key, rows: sortPrs(groupRows, sortMode) }))
    .sort((a, b) => {
      if (mode === 'priority') return b.rows[0]!.priority - a.rows[0]!.priority;
      return a.label.localeCompare(b.label);
    });
}

export function priorityLabel(priority: number): string {
  return `P${Number.isFinite(priority) ? priority : 0}`;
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
  const time = timestamp(value);
  if (!time) return '—';
  const seconds = Math.round((time - now) / 1000);
  const absolute = Math.abs(seconds);
  const formatter = new Intl.RelativeTimeFormat('en', { numeric: 'auto' });
  if (absolute < 60) return formatter.format(seconds, 'second');
  if (absolute < 3600) return formatter.format(Math.round(seconds / 60), 'minute');
  if (absolute < 86400) return formatter.format(Math.round(seconds / 3600), 'hour');
  if (absolute < 604800) return formatter.format(Math.round(seconds / 86400), 'day');
  return new Intl.DateTimeFormat('en', { month: 'short', day: 'numeric' }).format(time);
}

export function formatRelativeTimeCompact(value: string | number | undefined, now = Date.now()): string {
  const time = timestamp(value);
  if (!time) return '';
  const minutes = Math.max(0, Math.floor((now - time) / 60000));
  if (minutes < 60) return `${minutes}m`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)}h`;
  if (minutes < 43200) return `${Math.floor(minutes / 1440)}d`;
  if (minutes < 525600) return `${Math.floor(minutes / 43200)}mo`;
  return `${Math.floor(minutes / 525600)}y`;
}

export function formatDateTime(value: string | number | undefined): string {
  const time = timestamp(value);
  if (!time) return 'Not recorded';
  return new Intl.DateTimeFormat('en', {
    dateStyle: 'medium',
    timeStyle: 'short',
  }).format(time);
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
