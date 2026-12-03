import { useState } from 'react';
import { fireEvent, render, screen, within } from '@testing-library/react';
import App from './App';
import type { useWorkbench } from './state/useWorkbench';
import { makeBootstrap, makeDetail, makeRow } from './test/fixtures';
import type { PrDetail, PrKey, PrRow } from './types';

interface WorkbenchScenario {
  selected: PrKey | null;
  detail: PrDetail | null;
  rows?: PrRow[];
  language?: string;
}

const operations = {
  selectPr: vi.fn(),
  closeDetail: vi.fn(),
  updatePr: vi.fn(),
  batchUpdate: vi.fn(),
  reviewPr: vi.fn(),
  refresh: vi.fn(),
  sync: vi.fn(),
  syncAssigned: vi.fn(),
  setProfile: vi.fn(),
  logout: vi.fn(),
};

let scenario: WorkbenchScenario = { selected: null, detail: null };

vi.mock('./state/useWorkbench', () => ({
  useWorkbench: () => useWorkbenchMock(),
}));

function useWorkbenchMock(): ReturnType<typeof useWorkbench> {
  const [selected, setSelected] = useState<PrKey | null>(scenario.selected);
  const rows = scenario.rows ?? [makeRow()];

  return {
    session: 'authenticated',
    loginError: null,
    bootstrap: makeBootstrap({ language: scenario.language ?? 'en', total: rows.length }),
    rows,
    rowsLoading: false,
    inbox: null,
    inboxLoading: false,
    selected,
    detail: selected ? scenario.detail : null,
    detailLoading: Boolean(selected && !scenario.detail),
    detailError: null,
    pending: new Set<string>(),
    connection: 'connected',
    toasts: [],
    profileRevision: 0,
    login: vi.fn(),
    logout: operations.logout,
    selectPr: (key: PrKey) => {
      operations.selectPr(key);
      setSelected(key);
    },
    closeDetail: () => {
      operations.closeDetail();
      setSelected(null);
    },
    loadBootstrap: vi.fn(),
    loadDetail: vi.fn(),
    loadInbox: vi.fn(),
    loadRows: vi.fn(),
    updatePr: operations.updatePr,
    batchUpdate: operations.batchUpdate,
    refreshPr: vi.fn(),
    reviewPr: operations.reviewPr,
    importPr: vi.fn(),
    refresh: operations.refresh,
    sync: operations.sync,
    syncAssigned: operations.syncAssigned,
    setProfile: operations.setProfile,
    refreshInbox: vi.fn(),
    markInboxRead: vi.fn(),
    markAllInboxRead: vi.fn(),
    addInboxReview: vi.fn(),
    dismissToast: vi.fn(),
  };
}

function renderApp() {
  return render(<App />);
}

beforeEach(() => {
  scenario = { selected: null, detail: null };
  vi.clearAllMocks();
  operations.batchUpdate.mockResolvedValue(true);
});

describe('App detail overlay', () => {
  it('keeps the pull request list full width without rendering an empty detail panel', () => {
    const { container } = renderApp();

    expect(screen.queryByText('Select a pull request')).not.toBeInTheDocument();
    expect(container.querySelector('.detail-overlay')).not.toBeInTheDocument();
    expect(container.querySelector('.detail-panel')).not.toBeInTheDocument();
    expect(container.querySelector('.list-pane')).toBeInTheDocument();
    expect(container.querySelector('.app-background')).not.toHaveAttribute('inert');
    expect(container.querySelector('.list-heading')).not.toBeInTheDocument();
    expect(screen.getByRole('searchbox', { name: 'Search pull requests' })).toBeInTheDocument();
  });

  it('keeps a loading detail skeleton inside the overlay while the selected pull request loads', () => {
    scenario = { selected: { repo: 'acme/orbit', number: 42 }, detail: null };
    const { container } = renderApp();

    expect(container.querySelector('.detail-overlay .detail-skeleton')).toBeInTheDocument();
    expect(screen.queryByText('Select a pull request')).not.toBeInTheDocument();
  });

  it('overlays details without replacing or resizing the pull request list', () => {
    scenario = { selected: { repo: 'acme/orbit', number: 42 }, detail: makeDetail() };
    const { container } = renderApp();

    expect(container.querySelector('.workbench > .list-pane')).toBeInTheDocument();
    expect(container.querySelector('.workbench > .detail-panel')).not.toBeInTheDocument();
    expect(container.querySelector('.detail-overlay__dialog > .detail-panel--compact')).toBeInTheDocument();
    expect(container.querySelector('.app-background')).toHaveAttribute('inert');
    expect(container.querySelector('.app-background')).toHaveAttribute('aria-hidden', 'true');
    expect(screen.getByRole('dialog', { name: 'Pull request details for acme/orbit #42' })).toHaveAttribute('aria-modal', 'true');
    expect(screen.getByRole('dialog', { name: 'Pull request details for acme/orbit #42' })).toHaveFocus();
    expect(screen.getByRole('complementary', { name: 'Details for acme/orbit #42' })).toHaveClass('detail-panel--compact');
  });

  it('does not close the overlay when interacting inside the detail panel', () => {
    scenario = { selected: { repo: 'acme/orbit', number: 42 }, detail: makeDetail() };
    const { container } = renderApp();

    fireEvent.click(screen.getByRole('complementary', { name: 'Details for acme/orbit #42' }));

    expect(operations.closeDetail).not.toHaveBeenCalled();
    expect(container.querySelector('.detail-overlay')).toBeInTheDocument();
  });

  it.each([
    ['Escape', () => fireEvent.keyDown(window, { key: 'Escape' })],
    ['the close button', () => fireEvent.click(screen.getByRole('button', { name: 'Close pull request details' }))],
    ['the backdrop', () => fireEvent.click(document.querySelector('.detail-overlay')!)],
  ])('closes the overlay and re-enables the background with %s', (_name, close) => {
    scenario = { selected: { repo: 'acme/orbit', number: 42 }, detail: makeDetail() };
    const { container } = renderApp();

    close();

    expect(container.querySelector('.detail-overlay')).not.toBeInTheDocument();
    expect(container.querySelector('.detail-panel')).not.toBeInTheDocument();
    expect(container.querySelector('.list-pane')).toBeInTheDocument();
    expect(container.querySelector('.app-background')).not.toHaveAttribute('inert');
    expect(container.querySelector('.app-background')).not.toHaveAttribute('aria-hidden');
  });

  it('closes the overlay with Escape before clearing checked pull requests', () => {
    const row = makeRow();
    scenario = { selected: null, detail: null, rows: [row] };
    const { container } = renderApp();
    const tableRow = screen.getByRole('row', { name: 'acme/orbit #42: Improve review routing' });
    fireEvent.click(tableRow, { ctrlKey: true });
    fireEvent.keyDown(tableRow, { key: 'Enter' });
    expect(container.querySelector('.detail-overlay')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });

    expect(container.querySelector('.detail-overlay')).not.toBeInTheDocument();
    expect(screen.getByRole('checkbox', { name: 'Select acme/orbit #42' })).toBeChecked();
  });

  it('ignores background queue shortcuts while the overlay is open', () => {
    scenario = {
      selected: { repo: 'acme/orbit', number: 42 },
      detail: makeDetail(),
      rows: [makeRow({ title: 'First pull request' }), makeRow({ number: 43, title: 'Another pull request' })],
    };
    const { container } = renderApp();
    const search = container.querySelector('.search-field input')!;

    fireEvent.keyDown(window, { key: '/' });
    expect(search).not.toHaveFocus();
    fireEvent.keyDown(window, { key: 'ArrowDown' });
    expect(container.querySelector('.pr-row.is-selected')).toHaveTextContent('First pull request');
    fireEvent.keyDown(window, { key: 'Enter' });
    expect(operations.selectPr).not.toHaveBeenCalled();
    fireEvent.keyDown(window, { key: 'p' });
    expect(operations.batchUpdate).not.toHaveBeenCalled();
  });
});

describe('App toolbar and list interactions', () => {
  it('keeps synchronization operations wired to the existing workbench API', () => {
    renderApp();

    fireEvent.click(screen.getByRole('button', { name: 'Refresh pull request data' }));
    fireEvent.click(screen.getByRole('button', { name: 'Sync assigned pull requests' }));
    fireEvent.click(screen.getByRole('button', { name: 'Sync server' }));

    expect(operations.refresh).toHaveBeenCalledOnce();
    expect(operations.syncAssigned).toHaveBeenCalledOnce();
    expect(operations.sync).toHaveBeenCalledOnce();
  });

  it('keeps URL import, profile, theme, and settings controls available', () => {
    const { container } = renderApp();

    fireEvent.click(screen.getByRole('button', { name: 'URL' }));
    expect(container.querySelector('.modal')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

    fireEvent.change(screen.getByLabelText('Active profile'), { target: { value: 'default' } });
    expect(operations.setProfile).toHaveBeenCalledWith('default');

    fireEvent.click(screen.getByRole('button', { name: 'Use light theme' }));
    expect(document.documentElement).toHaveAttribute('data-theme', 'light');

    expect(screen.queryByRole('button', { name: 'Log out' })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Settings' }));
    fireEvent.click(screen.getByRole('button', { name: 'Log out' }));
    expect(operations.logout).toHaveBeenCalledOnce();
  });

  it('filters with the compact quality toggle and search shortcut', () => {
    scenario = {
      selected: null,
      detail: null,
      rows: [
        makeRow({ number: 1, title: 'High quality', score: 9 }),
        makeRow({ number: 2, title: 'Needs work', score: 7 }),
      ],
    };
    renderApp();

    fireEvent.click(screen.getByRole('button', { name: '★≥8' }));
    expect(screen.getByRole('row', { name: /#1: High quality/ })).toBeInTheDocument();
    expect(screen.queryByRole('row', { name: /#2: Needs work/ })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: '★≥8' }));
    fireEvent.keyDown(window, { key: '/' });
    const search = screen.getByRole('searchbox', { name: 'Search pull requests' });
    expect(search).toHaveFocus();
    fireEvent.change(search, { target: { value: 'needs' } });
    expect(screen.queryByRole('row', { name: /#1: High quality/ })).not.toBeInTheDocument();
    expect(screen.getByRole('row', { name: /#2: Needs work/ })).toBeInTheDocument();
  });

  it('sorts status groups by clicking column headers', () => {
    scenario = {
      selected: null,
      detail: null,
      rows: [
        makeRow({ number: 1, title: 'Bravo', updated_at: '2026-12-03T10:00:00Z' }),
        makeRow({ number: 2, title: 'Charlie', updated_at: '2026-12-02T10:00:00Z' }),
        makeRow({ number: 3, title: 'Alpha', updated_at: '2026-12-01T10:00:00Z' }),
      ],
    };
    const { container } = renderApp();
    const titles = () => [...container.querySelectorAll('.pr-row .pr-title')].map((cell) => cell.textContent);

    expect(titles()).toEqual(['Bravo', 'Charlie', 'Alpha']);
    fireEvent.click(screen.getByRole('button', { name: 'Title' }));
    expect(titles()).toEqual(['Alpha', 'Bravo', 'Charlie']);
    fireEvent.click(screen.getByRole('button', { name: 'Title' }));
    expect(titles()).toEqual(['Charlie', 'Bravo', 'Alpha']);
  });

  it('supports Ctrl and Shift selection and bottom batch updates', () => {
    const rows = [
      makeRow({ number: 1, title: 'One', updated_at: '2026-12-03T10:00:00Z' }),
      makeRow({ number: 2, title: 'Two', updated_at: '2026-12-02T10:00:00Z' }),
      makeRow({ number: 3, title: 'Three', updated_at: '2026-12-01T10:00:00Z' }),
    ];
    scenario = { selected: null, detail: null, rows };
    renderApp();

    fireEvent.click(screen.getByRole('row', { name: 'acme/orbit #1: One' }), { ctrlKey: true });
    fireEvent.click(screen.getByRole('row', { name: 'acme/orbit #3: Three' }), { shiftKey: true });

    expect(screen.getByRole('checkbox', { name: 'Select acme/orbit #1' })).toBeChecked();
    expect(screen.getByRole('checkbox', { name: 'Select acme/orbit #2' })).toBeChecked();
    expect(screen.getByRole('checkbox', { name: 'Select acme/orbit #3' })).toBeChecked();
    expect(screen.getByLabelText('Selected pull request actions')).toHaveTextContent('3 selected');

    fireEvent.change(screen.getByLabelText('Set selected priority'), { target: { value: '1' } });
    expect(operations.batchUpdate).toHaveBeenCalledWith(rows.map(({ repo, number }) => ({ repo, number })), { priority: 1 });

    fireEvent.click(screen.getByRole('row', { name: 'acme/orbit #2: Two' }));
    expect(operations.selectPr).toHaveBeenCalledWith(rows[1]);
    expect(screen.getByLabelText('Selected pull request actions')).toHaveTextContent('1 selected');
  });

  it('navigates visible rows without opening details until Enter', () => {
    const rows = [
      makeRow({ number: 1, title: 'One', updated_at: '2026-12-03T10:00:00Z' }),
      makeRow({ number: 2, title: 'Two', updated_at: '2026-12-02T10:00:00Z' }),
      makeRow({ number: 3, title: 'Three', updated_at: '2026-12-01T10:00:00Z' }),
    ];
    scenario = { selected: null, detail: null, rows };
    renderApp();

    fireEvent.keyDown(window, { key: 'ArrowDown' });
    expect(screen.getByRole('row', { name: 'acme/orbit #1: One' })).toHaveClass('is-selected');
    expect(operations.selectPr).not.toHaveBeenCalled();

    fireEvent.keyDown(window, { key: 'ArrowDown' });
    expect(screen.getByRole('row', { name: 'acme/orbit #2: Two' })).toHaveClass('is-selected');
    fireEvent.keyDown(window, { key: 'PageDown' });
    expect(screen.getByRole('row', { name: 'acme/orbit #3: Three' })).toHaveClass('is-selected');
    fireEvent.keyDown(window, { key: 'ArrowUp' });
    expect(screen.getByRole('row', { name: 'acme/orbit #2: Two' })).toHaveClass('is-selected');

    fireEvent.keyDown(window, { key: 'Enter' });
    expect(operations.selectPr).toHaveBeenCalledWith(rows[1]);
  });
});

describe('App detail tabs', () => {
  it('opens the Quality tab with the current Desktop dimension labels', () => {
    const base = makeDetail();
    scenario = {
      selected: { repo: 'acme/orbit', number: 42 },
      detail: makeDetail({
        review: {
          ...base.review,
          has: true,
          score: 9,
          dimensions: [['readability', 9]],
        },
      }),
      language: 'en',
    };
    renderApp();

    const details = screen.getByRole('complementary', { name: 'Details for acme/orbit #42' });
    expect(within(details).getByRole('button', { name: 'Importance' })).toHaveAttribute('aria-current', 'page');
    fireEvent.click(within(details).getByRole('button', { name: 'Quality' }));

    expect(within(details).getByRole('button', { name: 'Quality' })).toHaveAttribute('aria-current', 'page');
    expect(screen.getByRole('heading', { name: 'Quality dimensions (Readability 20% · Correctness risk 40% · Test coverage 20% · Security 20%)' })).toBeInTheDocument();
    expect(screen.getByText('Readability', { selector: '.dimension > span:first-child' })).toBeInTheDocument();
  });
});
