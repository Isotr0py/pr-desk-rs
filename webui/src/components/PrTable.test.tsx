import { fireEvent, render, screen, within } from '@testing-library/react';
import type { ComponentProps } from 'react';
import { DEFAULT_PR_SORT } from '../lib/utils';
import { makeRow } from '../test/fixtures';
import { PrTable } from './PrTable';

type TableProps = ComponentProps<typeof PrTable>;

function tableProps(overrides: Partial<TableProps> = {}): TableProps {
  return {
    groups: [{ key: 'needs-review', label: 'To Review', rows: [makeRow()] }],
    selected: null,
    checked: new Set(),
    collapsed: new Set(),
    loading: false,
    sort: DEFAULT_PR_SORT,
    onSort: vi.fn(),
    onSelect: vi.fn(),
    onActivate: vi.fn(),
    onCheck: vi.fn(),
    onCheckGroup: vi.fn(),
    onToggleGroup: vi.fn(),
    onUpdate: vi.fn(),
    ...overrides,
  };
}

describe('PrTable compact desktop layout', () => {
  it('renders one header and every desktop column without a second metadata line', () => {
    const { container } = render(<PrTable {...tableProps()} />);

    expect(container.querySelectorAll('thead tr')).toHaveLength(1);
    expect(container.querySelectorAll('colgroup col')).toHaveLength(14);
    expect([...container.querySelectorAll('thead th .sort-button > span:first-child')].map((label) => label.textContent)).toEqual([
      'P', '#', 'Title', 'Author', 'Assignee', 'Turn', 'Rev', 'CI', 'Size', '+/-', 'Imp', 'Quality', 'Upd',
    ]);
    expect(container.querySelector('.pr-title--two-line')).not.toBeInTheDocument();
    expect(container.querySelector('.pr-meta')).not.toBeInTheDocument();
    expect(container.querySelector('.table-scroll > .pr-table')).toBeInTheDocument();
  });

  it('renders importance and quality separately with zero and missing values intact', () => {
    const rows = [
      makeRow({ number: 1, title: 'Metrics', score: 8.25, importance_score: 6.75, pinned: 1, on_board: 1 }),
      makeRow({ number: 2, title: 'Zero metrics', score: 0, importance_score: 0 }),
      makeRow({ number: 3, title: 'Missing metrics', score: null, importance_score: null, ci_status: null, review_decision: null }),
    ];
    render(<PrTable {...tableProps({ groups: [{ key: 'repo', label: 'acme/orbit', rows }] })} />);

    const metricsRow = screen.getByRole('row', { name: 'acme/orbit #1: Metrics' });
    expect(within(metricsRow).getByTitle('Importance score')).toHaveTextContent('6.8');
    expect(within(metricsRow).getByTitle('Quality score')).toHaveTextContent('8.3');
    expect(within(metricsRow).getByTitle('Pinned')).toBeInTheDocument();
    expect(within(metricsRow).getByTitle('On board')).toBeInTheDocument();
    expect(within(metricsRow).getByText('+120')).toBeInTheDocument();
    expect(within(metricsRow).getByText('-30')).toBeInTheDocument();

    const zeroRow = screen.getByRole('row', { name: 'acme/orbit #2: Zero metrics' });
    expect(within(zeroRow).getByTitle('Importance score')).toHaveTextContent('0.0');
    expect(within(zeroRow).getByTitle('Quality score')).toHaveTextContent('0.0');

    const missingRow = screen.getByRole('row', { name: 'acme/orbit #3: Missing metrics' });
    expect(within(missingRow).getByTitle('Importance score')).toBeEmptyDOMElement();
    expect(within(missingRow).getByTitle('Quality score')).toBeEmptyDOMElement();
  });

  it('exposes clickable Title sorting through aria-sort instead of arrow text', () => {
    const props = tableProps({ sort: { column: 'title', ascending: true } });
    const { rerender } = render(<PrTable {...props} />);

    const titleButton = screen.getByRole('button', { name: 'Title' });
    expect(titleButton.closest('th')).toHaveAttribute('aria-sort', 'ascending');
    fireEvent.click(titleButton);
    expect(props.onSort).toHaveBeenCalledWith('title');

    rerender(<PrTable {...props} sort={{ column: 'title', ascending: false }} />);
    const descendingTitle = screen.getByRole('button', { name: 'Title' });
    expect(descendingTitle.closest('th')).toHaveAttribute('aria-sort', 'descending');
    fireEvent.click(descendingTitle);
    expect(props.onSort).toHaveBeenCalledTimes(2);
    expect(props.onSort).toHaveBeenLastCalledWith('title');

    fireEvent.click(screen.getByRole('button', { name: 'Quality' }));
    expect(props.onSort).toHaveBeenLastCalledWith('score');
  });

  it('keeps ordinary, modified, checkbox, and keyboard selection distinct', () => {
    const row = makeRow();
    const props = tableProps();
    render(<PrTable {...props} />);
    const tableRow = screen.getByRole('row', { name: 'acme/orbit #42: Improve review routing' });

    fireEvent.click(tableRow);
    expect(props.onSelect).toHaveBeenLastCalledWith(row, { toggle: false, range: false });
    fireEvent.click(tableRow, { ctrlKey: true });
    expect(props.onSelect).toHaveBeenLastCalledWith(row, { toggle: true, range: false });
    fireEvent.click(tableRow, { metaKey: true, shiftKey: true });
    expect(props.onSelect).toHaveBeenLastCalledWith(row, { toggle: true, range: true });

    fireEvent.click(screen.getByRole('checkbox', { name: 'Select acme/orbit #42' }));
    expect(props.onCheck).toHaveBeenCalledWith(row, true);

    fireEvent.keyDown(tableRow, { key: 'Enter' });
    expect(props.onActivate).toHaveBeenCalledWith(row);
    fireEvent.keyDown(tableRow, { key: ' ' });
    expect(props.onSelect).toHaveBeenLastCalledWith(row, { toggle: true, range: false });
  });

  it('collapses groups and selects a whole status group', () => {
    const rows = [makeRow(), makeRow({ number: 43 })];
    const props = tableProps({ groups: [{ key: 'needs-review', label: 'To Review', rows }] });
    render(<PrTable {...props} />);

    fireEvent.click(screen.getByRole('button', { name: 'To Review 2' }));
    expect(props.onToggleGroup).toHaveBeenCalledWith('needs-review');
    fireEvent.click(screen.getByRole('button', { name: 'Select To Review' }));
    expect(props.onCheckGroup).toHaveBeenCalledWith(rows, true);
  });

  it('uses the existing update API for pin, board, and reject quick actions', () => {
    const row = makeRow({ pinned: 1, on_board: 0, status: 'pending' });
    const props = tableProps({ groups: [{ key: 'pinned', label: 'Pinned', rows: [row] }] });
    render(<PrTable {...props} />);

    fireEvent.click(screen.getByRole('button', { name: 'Unpin acme/orbit #42' }));
    expect(props.onUpdate).toHaveBeenCalledWith(row, { pinned: false });
    fireEvent.click(screen.getByRole('button', { name: 'Add to board acme/orbit #42' }));
    expect(props.onUpdate).toHaveBeenCalledWith(row, { on_board: true });
    fireEvent.click(screen.getByRole('button', { name: 'Skip acme/orbit #42' }));
    expect(props.onUpdate).toHaveBeenCalledWith(row, { status: 'rejected' });
    expect(props.onSelect).not.toHaveBeenCalled();
  });
});
