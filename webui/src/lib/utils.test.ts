import { makeRow } from '../test/fixtures';
import {
  filterPrs,
  formatMetric,
  groupPrs,
  importanceScore,
  isFlagSet,
  parseFlexibleList,
  PRIORITIES,
  prId,
  qualityScore,
  safeExternalUrl,
  scorePercent,
  scoreTone,
  sortPrs,
} from './utils';

describe('PR selectors', () => {
  it('filters across identity, author, tags, and JSON-encoded organizations', () => {
    const rows = [
      makeRow({ title: 'Fix race condition', author_orgs: '["Important Org"]' }),
      makeRow({ repo: 'acme/other', number: 8, title: 'Documentation', author: 'writer', tags: ['docs'] }),
    ];

    expect(filterPrs(rows, { search: 'important org', highScoreOnly: false })).toHaveLength(1);
    expect(filterPrs(rows, { search: 'docs', highScoreOnly: false })[0]?.number).toBe(8);
    expect(filterPrs(rows, { search: 'orbit#42', highScoreOnly: false })).toHaveLength(1);
  });

  it('filters only on quality >= 8 and excludes zero, missing, and null quality', () => {
    const rows = [
      makeRow({ number: 1, score: null, importance_score: 10 }),
      makeRow({ number: 2, score: undefined, importance_score: 10 }),
      makeRow({ number: 3, score: 0, importance_score: 10 }),
      makeRow({ number: 4, score: 7.99, importance_score: 10 }),
      makeRow({ number: 5, score: 8, importance_score: 0 }),
      makeRow({ number: 6, score: 9.5, importance_score: null }),
    ];

    expect(filterPrs(rows, { search: '', highScoreOnly: true }).map((row) => row.number)).toEqual([5, 6]);
  });

  it('keeps quality and importance independent, including numeric zero', () => {
    const row = makeRow({ score: 0, importance_score: 9 });

    expect(qualityScore(row)).toBe(0);
    expect(importanceScore(row)).toBe(9);
    expect(formatMetric(qualityScore(row))).toBe('0.0');
    expect(formatMetric(null)).toBe('—');
    expect(formatMetric(undefined)).toBe('—');
    expect(scoreTone(5.9)).toBe('poor');
    expect(scoreTone(6)).toBe('low');
    expect(scoreTone(7)).toBe('medium');
    expect(scoreTone(8)).toBe('high');
    expect(scoreTone(9)).toBe('excellent');
  });

  it.each([
    [0, 0],
    [10, 100],
    [-1, 0],
    [11, 100],
    [Number.NaN, 0],
    [Number.POSITIVE_INFINITY, 0],
    [Number.NEGATIVE_INFINITY, 0],
    [9, 90],
  ])('converts score %s to a clamped bar percentage', (score, expected) => {
    expect(scorePercent(score)).toBe(expected);
  });

  it('sorts by quality with zero distinct from missing and missing always last', () => {
    const rows = [
      makeRow({ number: 1, score: null, pinned: 1 }),
      makeRow({ number: 2, score: 0 }),
      makeRow({ number: 3, score: 9 }),
      makeRow({ number: 4, score: 1 }),
    ];
    const snapshot = [...rows];

    expect(sortPrs(rows, 'score').map((row) => row.number)).toEqual([3, 4, 2, 1]);
    expect(rows).toEqual(snapshot);
  });

  it('uses fixed exclusive status groups in desktop order and omits empty or unknown groups', () => {
    const rows = [
      makeRow({ number: 1, status: 'reviewed', pinned: 1, on_board: 1 }),
      makeRow({ number: 2, status: 'pending', pinned: 0, on_board: 1 }),
      makeRow({ number: 3, status: 'pending', pinned: null, on_board: 0 }),
      makeRow({ number: 4, status: 'failed' }),
      makeRow({ number: 5, status: 'reviewed' }),
      makeRow({ number: 6, status: 'rejected' }),
      makeRow({ number: 7, status: 'merged' }),
      makeRow({ number: 8, status: 'closed' }),
      makeRow({ number: 9, status: 'draft' }),
      makeRow({ number: 10, status: 'pending', pinned: true }),
    ];

    const groups = groupPrs(rows, 'status');

    expect(groups.map((group) => group.key)).toEqual(['pinned', 'board', 'needs-review', 'reviewed', 'rejected', 'closed']);
    expect(groups.map((group) => group.rows.map((row) => row.number))).toEqual([[1, 10], [2], [3], [4, 5], [6], [7, 8]]);
    expect(groups.flatMap((group) => group.rows)).toHaveLength(9);
    expect(groupPrs([makeRow({ status: 'pending' })], 'status').map((group) => group.key)).toEqual(['needs-review']);
  });

  it('defaults group sorting to recently updated', () => {
    const rows = [
      makeRow({ number: 1, updated_at: '2026-11-30T10:00:00Z' }),
      makeRow({ number: 2, updated_at: '2026-12-01T10:00:00Z' }),
    ];

    expect(groupPrs(rows, 'status')[0]?.rows.map((row) => row.number)).toEqual([2, 1]);
  });

  it('normalizes numeric and nullable database flags', () => {
    expect(isFlagSet(1)).toBe(true);
    expect(isFlagSet(true)).toBe(true);
    expect(isFlagSet(0)).toBe(false);
    expect(isFlagSet(null)).toBe(false);
    expect(isFlagSet(undefined)).toBe(false);
  });

  it('parses list fields from either arrays, JSON, or comma-separated text', () => {
    expect(parseFlexibleList('[{"login":"hubot"}]')).toEqual([{ login: 'hubot' }]);
    expect(parseFlexibleList('acme, platform')).toEqual(['acme', 'platform']);
    expect(parseFlexibleList(['acme'])).toEqual(['acme']);
  });

  it('limits priorities to P0-P3 and rejects unsafe external links', () => {
    expect([...PRIORITIES]).toEqual([0, 1, 2, 3]);
    expect(prId(makeRow())).toBe('acme/orbit#42');
    expect(sortPrs([makeRow({ number: 1 }), makeRow({ number: 2 })], 'number')[0]?.number).toBe(2);
    expect(safeExternalUrl('javascript:alert(1)')).toBeUndefined();
    expect(safeExternalUrl('https://github.com/acme/orbit/pull/42')).toContain('github.com');
  });
});
