import { render, screen, within } from '@testing-library/react';
import { makeRow } from '../test/fixtures';
import { PrTable } from './PrTable';

describe('PrTable metrics', () => {
  it('renders importance and quality separately with zero and missing values intact', () => {
    const rows = [
      makeRow({ number: 1, title: 'Metrics', score: 8.25, importance_score: 6.75, pinned: 1, on_board: 1 }),
      makeRow({ number: 2, title: 'Zero metrics', score: 0, importance_score: 0 }),
      makeRow({ number: 3, title: 'Missing metrics', score: null, importance_score: null, ci_status: null, review_decision: null }),
    ];
    render(<PrTable groups={[{ key: 'repo', label: 'acme/orbit', rows }]} selected={null} checked={new Set()} loading={false} onSelect={vi.fn()} onCheck={vi.fn()} onCheckGroup={vi.fn()} onPin={vi.fn()} />);

    expect(screen.getByRole('columnheader', { name: 'Imp' })).toBeInTheDocument();
    expect(screen.getByRole('columnheader', { name: 'Rev' })).toBeInTheDocument();

    const metricsRow = screen.getByRole('row', { name: 'acme/orbit #1: Metrics' });
    expect(within(metricsRow).getByText('Metrics')).toHaveClass('pr-title--two-line');

    const repository = within(metricsRow).getByText('acme/orbit');
    expect(repository).toHaveClass('pr-repo');
    const organizationAvatar = repository.querySelector('.avatar');
    expect(organizationAvatar).toHaveClass('avatar--org', 'avatar--sm');
    expect(organizationAvatar).toHaveAttribute('src', 'https://github.com/acme.png?size=128');

    const author = within(metricsRow).getByText('by octocat');
    expect(author).toHaveClass('pr-author');
    const authorAvatar = author.querySelector('.avatar');
    expect(authorAvatar).toHaveClass('avatar--user', 'avatar--sm');
    expect(authorAvatar).toHaveAttribute('src', 'https://github.com/octocat.png?size=128');

    expect(within(metricsRow).getByTitle('Importance score')).toHaveTextContent('6.8');
    expect(within(metricsRow).getByTitle('Importance score')).toHaveClass('score--low');
    expect(within(metricsRow).getByTitle('Quality score')).toHaveTextContent('8.3');
    expect(within(metricsRow).getByTitle('Quality score')).toHaveClass('score--high');
    expect(screen.getByRole('button', { name: 'Unpin acme/orbit #1' })).toBeInTheDocument();
    expect(within(metricsRow).getByText('On board')).toBeInTheDocument();

    const zeroRow = screen.getByRole('row', { name: 'acme/orbit #2: Zero metrics' });
    expect(within(zeroRow).getByTitle('Importance score')).toHaveTextContent('0.0');
    expect(within(zeroRow).getByTitle('Importance score')).toHaveClass('score--poor');
    expect(within(zeroRow).getByTitle('Quality score')).toHaveTextContent('0.0');
    expect(within(zeroRow).getByTitle('Quality score')).toHaveClass('score--poor');

    const missingRow = screen.getByRole('row', { name: 'acme/orbit #3: Missing metrics' });
    expect(within(missingRow).getByTitle('Importance score')).toHaveTextContent('—');
    expect(within(missingRow).getByTitle('Quality score')).toHaveTextContent('—');
  });
});
