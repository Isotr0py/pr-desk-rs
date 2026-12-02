import { useState } from 'react';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import App from './App';
import { makeBootstrap, makeDetail, makeInbox, makeRow } from './test/fixtures';
import type { InboxPage, InboxRow, PrDetail, PrKey, PrRow } from './types';
import { readyView } from './state/viewState';

interface WorkbenchScenario {
  selected: PrKey | null;
  detail: PrDetail | null;
  rows?: PrRow[];
  language?: string;
  inbox?: InboxPage | null;
  preview?: { row: InboxRow; key: PrKey | null } | null;
}

let scenario: WorkbenchScenario = { selected: null, detail: null };
const mockCalls = {
  updatePr: vi.fn(),
  batchUpdate: vi.fn(),
};

beforeEach(() => {
  mockCalls.updatePr.mockReset();
  mockCalls.batchUpdate.mockReset();
});

vi.mock('./state/useWorkbench', () => ({
  useWorkbench: () => useWorkbenchMock(),
}));

function useWorkbenchMock() {
  const [selected, setSelected] = useState<PrKey | null>(scenario.selected);
  const [preview, setPreview] = useState<{ row: InboxRow; key: PrKey | null } | null>(scenario.preview ?? null);
  const rows = scenario.rows ?? [makeRow()];
  const inbox = scenario.inbox ?? null;

  return {
    session: 'authenticated',
    loginError: null,
    bootstrap: makeBootstrap({ language: scenario.language ?? 'en' }),
    rows,
    rowsLoading: false,
    rowsError: null,
    rowsView: readyView(rows.length > 0),
    inbox,
    inboxLoading: false,
    inboxError: null,
    inboxView: readyView(Boolean(inbox?.rows.length)),
    preview,
    previewDetail: null,
    previewLoading: false,
    previewError: null,
    selected,
    detail: selected && scenario.detail ? { ...scenario.detail, repo: selected.repo, number: selected.number } : null,
    detailLoading: Boolean(selected && !scenario.detail),
    detailError: null,
    reviewError: null,
    pending: new Set<string>(),
    connection: 'connected',
    toasts: [],
    profileRevision: 0,
    login: vi.fn(),
    logout: vi.fn(),
    retrySession: vi.fn(),
    selectPr: (key: PrKey) => setSelected(key),
    closeDetail: () => setSelected(null),
    selectInboxPreview: (row: InboxRow) => setPreview({ row, key: typeof row.number === 'number' ? { repo: row.repo, number: row.number } : null }),
    closeInboxPreview: () => setPreview(null),
    refreshInboxPreview: vi.fn(),
    loadBootstrap: vi.fn(),
    loadDetail: vi.fn(),
    loadInbox: vi.fn(),
    loadRows: vi.fn(),
    updatePr: mockCalls.updatePr,
    batchUpdate: mockCalls.batchUpdate,
    refreshPr: vi.fn(),
    reviewPr: vi.fn(),
    reviewDraft: () => ({ text: '', anchor: {} }),
    updateReviewDraft: vi.fn(),
    sendReviewInteraction: vi.fn().mockResolvedValue(true),
    retryReviewInteraction: vi.fn().mockResolvedValue(true),
    importPr: vi.fn(),
    refresh: vi.fn(),
    sync: vi.fn(),
    syncAssigned: vi.fn(),
    setProfile: vi.fn(),
    refreshInbox: vi.fn(),
    markInboxRead: vi.fn(),
    markAllInboxRead: vi.fn(),
    addInboxReview: vi.fn(),
    copyToProfile: vi.fn(),
    deletePrs: vi.fn(),
    notify: vi.fn(),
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
    fireEvent.keyDown(window, { key: 'Escape' });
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

    fireEvent.click(screen.getByRole('tab', { name: 'Quality' }));

    expect(screen.getByRole('heading', { name: '质量分项（可读性 20% · 正确性风险 40% · 测试覆盖 20% · 安全 20%）' })).toBeInTheDocument();
    expect(screen.getByText('可读性', { selector: '.dimension > span' })).toBeInTheDocument();
  });
});

describe('App selection and keyboard parity', () => {
  beforeEach(() => {
    scenario = {
      selected: { repo: 'acme/orbit', number: 42 },
      detail: makeDetail(),
      rows: [makeRow(), makeRow({ number: 43, title: 'Another pull request' })],
    };
  });

  it('closes detail before clearing modifier selection on Escape', async () => {
    const { container } = renderApp();
    fireEvent.keyDown(window, { key: 'Escape' });
    fireEvent.click(screen.getByRole('row', { name: 'acme/orbit #43: Another pull request' }), { ctrlKey: true });
    fireEvent.click(screen.getByRole('row', { name: 'acme/orbit #42: Improve review routing' }), { ctrlKey: true });
    fireEvent.keyDown(window, { key: 'Enter' });

    expect(screen.getByLabelText('2 selected pull requests')).toBeInTheDocument();
    expect(screen.getByRole('complementary', { name: 'Details for acme/orbit #42' })).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.getByLabelText('2 selected pull requests')).toBeInTheDocument();
    expect(screen.queryByRole('complementary')).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() => expect(container.querySelector('.batch-bar')).not.toBeInTheDocument());
  });

  it('extends a shift range from the selected anchor', () => {
    renderApp();
    fireEvent.keyDown(window, { key: 'Escape' });
    fireEvent.click(screen.getByRole('row', { name: 'acme/orbit #42: Improve review routing' }));
    fireEvent.keyDown(window, { key: 'Escape' });
    fireEvent.click(screen.getByRole('row', { name: 'acme/orbit #43: Another pull request' }), { shiftKey: true });

    expect(screen.getByLabelText('2 selected pull requests')).toBeInTheDocument();
    expect(screen.queryByRole('complementary')).not.toBeInTheDocument();
  });

  it('moves focus without opening details and activates the focused row with Enter', async () => {
    renderApp();
    fireEvent.keyDown(window, { key: 'Escape' });
    fireEvent.keyDown(window, { key: 'ArrowDown' });
    expect(screen.queryByRole('complementary')).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Enter' });
    await waitFor(() => expect(screen.getByRole('complementary', { name: 'Details for acme/orbit #43' })).toBeInTheDocument());
  });

  it('applies pin and priority shortcuts to the effective target', () => {
    renderApp();
    fireEvent.keyDown(window, { key: 'Escape' });
    fireEvent.keyDown(window, { key: 'p' });
    expect(mockCalls.updatePr).toHaveBeenCalledWith(expect.objectContaining({ number: 42 }), { pinned: true });

    fireEvent.keyDown(window, { key: '2' });
    expect(mockCalls.batchUpdate).toHaveBeenCalledWith([{ repo: 'acme/orbit', number: 42 }], { priority: 2 });
  });

  it('blocks background rows and mutations while the detail overlay is open', () => {
    const { container } = renderApp();
    expect(container.querySelector('.list-pane')).toHaveAttribute('inert');

    fireEvent.keyDown(window, { key: 'ArrowDown' });
    fireEvent.keyDown(window, { key: 'Enter' });
    fireEvent.keyDown(window, { key: 'p' });
    fireEvent.keyDown(window, { key: '2' });

    expect(mockCalls.updatePr).not.toHaveBeenCalled();
    expect(mockCalls.batchUpdate).not.toHaveBeenCalled();
    expect(screen.getByRole('complementary', { name: 'Details for acme/orbit #42' })).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(container.querySelector('.list-pane')).not.toHaveAttribute('inert');
    fireEvent.keyDown(window, { key: 'p' });
    expect(mockCalls.updatePr).toHaveBeenCalledOnce();
  });

  it('closes detail before focusing search with slash', async () => {
    const { container } = renderApp();
    fireEvent.keyDown(window, { key: '/' });

    await waitFor(() => expect(container.querySelector('.detail-panel')).not.toBeInTheDocument());
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('searchbox', { name: 'Search pull requests' })));
  });

  it('closes the notification preview before a retained PR selection in Inbox', async () => {
    scenario = {
      selected: { repo: 'acme/orbit', number: 42 },
      detail: makeDetail(),
      inbox: makeInbox({
        all: true,
        rows: [{
          id: '123',
          repo: 'acme/orbit',
          number: 42,
          title: 'Review requested',
          state: 'open',
          kind: 'PullRequest',
          reason: 'review_requested',
          updated_at: '2026-12-01T10:00:00Z',
          unread: false,
          url: 'https://github.com/acme/orbit/pull/42',
          added: false,
        }],
      }),
    };
    const { container } = renderApp();
    expect(screen.getByRole('complementary', { name: 'Details for acme/orbit #42' })).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Inbox' }));
    fireEvent.click(container.querySelector('.inbox-row')!);
    expect(container.querySelector('.inbox-preview')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(container.querySelector('.inbox-preview')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Pull requests/ }));
    expect(screen.getByRole('complementary', { name: 'Details for acme/orbit #42' })).toBeInTheDocument();
  });
});
