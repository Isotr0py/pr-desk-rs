import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { makeRow } from '../test/fixtures';
import { prId } from '../lib/utils';
import { SelectionBar } from './SelectionBar';

describe('SelectionBar workflow status', () => {
  it('supports Pending, Reviewed, and Rejected with the same target keys', async () => {
    const user = userEvent.setup();
    const row = makeRow();
    const onBatch = vi.fn();
    render(<SelectionBar rows={[row]} checked={new Set([prId(row)])} selected={null} activeProfile="local" pending={new Set()} onBatch={onBatch} onReview={vi.fn()} onCopyLinks={vi.fn()} onCopyProfile={vi.fn()} onDelete={vi.fn()} onOpen={vi.fn()} onClear={vi.fn()} />);
    const select = screen.getByRole('combobox', { name: 'Set selected status' });

    expect(screen.getByRole('option', { name: 'Pending' })).toBeInTheDocument();
    expect(screen.getByRole('option', { name: 'Reviewed' })).toBeInTheDocument();
    expect(screen.getByRole('option', { name: 'Rejected' })).toBeInTheDocument();
    await user.selectOptions(select, 'reviewed');
    expect(onBatch).toHaveBeenCalledWith([{ repo: row.repo, number: row.number }], { status: 'reviewed' });
  });
});
