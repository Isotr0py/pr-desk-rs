import { ApiClient } from '../lib/api';
import { groupPrs, prId, sortPrs } from '../lib/utils';
import type { PrRow } from '../types';
import fixture from './fixtures/workbench-list.json';

async function sharedRows(): Promise<PrRow[]> {
  vi.stubGlobal('fetch', vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify(fixture.rows), {
    status: 200,
    headers: { 'Content-Type': 'application/json' },
  })));
  return new ApiClient().prs();
}

function shape(groups: ReturnType<typeof groupPrs>) {
  return {
    labels: groups.map((group) => group.label),
    numbers: groups.map((group) => group.rows.map((row) => row.number)),
  };
}

describe('shared workbench list fixture', () => {
  it('matches repository groups and both updated directions', async () => {
    const rows = await sharedRows();

    expect(shape(groupPrs(rows, 'repo', 'updated', 'desc'))).toEqual(fixture.repository_updated_desc);
    expect(shape(groupPrs(rows, 'repo', 'updated', 'asc'))).toEqual(fixture.repository_updated_asc);
  });

  it('matches priority groups, quality order, and null versus zero scores', async () => {
    const rows = await sharedRows();

    expect(shape(groupPrs(rows, 'priority', 'score', 'desc'))).toEqual(fixture.priority_score_desc);
    expect(sortPrs(rows, 'score', 'asc').map((row) => row.number)).toEqual(fixture.score_ascending_numbers);
    expect(sortPrs(rows, 'score', 'desc').map((row) => row.number)).toEqual(fixture.score_descending_numbers);
  });

  it('does not add a pinned tie-break beyond the shared comparator', async () => {
    const rows = await sharedRows();
    const tied = rows.map((row) => ({ ...row, score: 9, pinned: row.number === 2 ? 1 : 0 }));

    expect(sortPrs(tied, 'score', 'desc').map(prId)).toEqual(fixture.pinned_tie_break_ids);
  });
});
