import { useState } from 'react';
import { fireEvent, render, screen } from '@testing-library/react';
import App from './App';
import { makeBootstrap, makeDetail, makeRow } from './test/fixtures';
import type { PrDetail, PrKey, PrRow } from './types';

interface WorkbenchScenario {
  selected: PrKey | null;
  detail: PrDetail | null;
  rows?: PrRow[];
  language?: string;
}

let scenario: WorkbenchScenario = { selected: null, detail: null };

vi.mock('./state/useWorkbench', () => ({
  useWorkbench: () => useWorkbenchMock(),
}));

function useWorkbenchMock() {
  const [selected, setSelected] = useState<PrKey | null>(scenario.selected);
  const rows = scenario.rows ?? [makeRow()];

  return {
    session: 'authenticated',
    loginError: null,
    bootstrap: makeBootstrap({ language: scenario.language ?? 'en' }),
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
    logout: vi.fn(),
    selectPr: (key: PrKey) => setSelected(key),
    closeDetail: () => setSelected(null),
    loadBootstrap: vi.fn(),
    loadDetail: vi.fn(),
    loadInbox: vi.fn(),
    loadRows: vi.fn(),
    updatePr: vi.fn(),
    batchUpdate: vi.fn(),
    refreshPr: vi.fn(),
    reviewPr: vi.fn(),
    importPr: vi.fn(),
    refresh: vi.fn(),
    sync: vi.fn(),
    syncAssigned: vi.fn(),
    setProfile: vi.fn(),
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
});

describe('App detail layout', () => {
  it('keeps the pull request list full width without rendering an empty detail panel', () => {
    const { container } = renderApp();

    expect(screen.queryByText('Select a pull request')).not.toBeInTheDocument();
    expect(container.querySelector('.detail-panel')).not.toBeInTheDocument();
    expect(container.querySelector('.list-pane')).toBeInTheDocument();
    expect(container.querySelector('.app-shell')).not.toHaveClass('has-detail', 'detail-focused');
  });

  it('shows selected pull request details in the default overlay state', () => {
    scenario = { selected: { repo: 'acme/orbit', number: 42 }, detail: makeDetail() };
    const { container } = renderApp();

    expect(container.querySelector('.app-shell')).toHaveClass('has-detail');
    expect(container.querySelector('.app-shell')).not.toHaveClass('detail-focused');
    expect(container.querySelector('.list-pane')).toBeInTheDocument();
    expect(screen.getByRole('complementary', { name: 'Details for acme/orbit #42' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Expand details to full width' })).toBeInTheDocument();
  });

  it('keeps a loading detail skeleton while the selected pull request loads', () => {
    scenario = { selected: { repo: 'acme/orbit', number: 42 }, detail: null };
    const { container } = renderApp();

    expect(container.querySelector('.detail-skeleton')).toBeInTheDocument();
    expect(screen.queryByText('Select a pull request')).not.toBeInTheDocument();
  });

  it('switches between full-width details and the overlay view', () => {
    scenario = { selected: { repo: 'acme/orbit', number: 42 }, detail: makeDetail() };
    const { container } = renderApp();

    expect(container.querySelector('.app-shell')).not.toHaveClass('detail-focused');
    expect(container.querySelector('.list-pane')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Expand details to full width' }));
    expect(container.querySelector('.app-shell')).toHaveClass('detail-focused');
    expect(screen.getByRole('button', { name: 'Restore overlay view' })).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Restore overlay view' }));
    expect(container.querySelector('.app-shell')).toHaveClass('has-detail');
    expect(container.querySelector('.app-shell')).not.toHaveClass('detail-focused');
    expect(container.querySelector('.list-pane')).toBeInTheDocument();
    expect(screen.getByRole('complementary', { name: 'Details for acme/orbit #42' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Expand details to full width' })).toBeInTheDocument();
  });

  it('closes focused details back to the full width list', () => {
    scenario = { selected: { repo: 'acme/orbit', number: 42 }, detail: makeDetail() };
    const { container } = renderApp();

    fireEvent.click(screen.getByRole('button', { name: 'Expand details to full width' }));
    fireEvent.click(screen.getByRole('button', { name: 'Close pull request details' }));

    expect(container.querySelector('.app-shell')).not.toHaveClass('has-detail', 'detail-focused');
    expect(container.querySelector('.detail-panel')).not.toBeInTheDocument();
    expect(container.querySelector('.list-pane')).toBeInTheDocument();
  });

  it.each([
    ['Escape', (_container: HTMLElement) => fireEvent.keyDown(window, { key: 'Escape' })],
    ['the backdrop', (container: HTMLElement) => fireEvent.click(container.querySelector('.mobile-detail-backdrop')!)],
  ])('resets focused details to the full-width list when closing with %s', (_name, close) => {
    scenario = { selected: { repo: 'acme/orbit', number: 42 }, detail: makeDetail() };
    const { container } = renderApp();

    fireEvent.click(screen.getByRole('button', { name: 'Expand details to full width' }));
    close(container);

    expect(container.querySelector('.app-shell')).not.toHaveClass('has-detail', 'detail-focused');
    expect(container.querySelector('.detail-panel')).not.toBeInTheDocument();
    expect(container.querySelector('.list-pane')).toBeInTheDocument();
  });

  it('restores the overlay view when another pull request is selected', () => {
    scenario = {
      selected: { repo: 'acme/orbit', number: 42 },
      detail: makeDetail(),
      rows: [makeRow(), makeRow({ number: 43, title: 'Another pull request' })],
    };
    const { container } = renderApp();

    fireEvent.click(screen.getByRole('button', { name: 'Expand details to full width' }));
    fireEvent.click(screen.getByRole('row', { name: 'acme/orbit #43: Another pull request' }));

    expect(container.querySelector('.app-shell')).toHaveClass('has-detail');
    expect(container.querySelector('.app-shell')).not.toHaveClass('detail-focused');
    expect(screen.getByRole('button', { name: 'Expand details to full width' })).toBeInTheDocument();
  });
});


describe('App review language', () => {
  it('passes the bootstrap language to quality dimensions', () => {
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
      language: 'zh',
    };
    renderApp();

    fireEvent.click(screen.getByRole('button', { name: 'Review' }));

    expect(screen.getByRole('heading', { name: '质量分项（可读性 20% · 正确性风险 40% · 测试覆盖 20% · 安全 20%）' })).toBeInTheDocument();
    expect(screen.getByText('可读性', { selector: '.dimension > span' })).toBeInTheDocument();
  });
});
