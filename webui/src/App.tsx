import { CheckSquare2, ChevronDown, LoaderCircle, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { Brand } from './components/Brand';
import { DetailPanel } from './components/DetailPanel';
import { ImportDialog } from './components/ImportDialog';
import { InboxPanel } from './components/InboxPanel';
import { Login } from './components/Login';
import { PrTable } from './components/PrTable';
import { ToastStack } from './components/ToastStack';
import { TopBar } from './components/TopBar';
import { DEFAULT_PR_SORT, filterPrs, groupPrs, isFlagSet, nextPrSort, PRIORITIES, prId, safeExternalUrl, samePr } from './lib/utils';
import type { PrSort, PrSortColumn } from './lib/utils';
import { useWorkbench } from './state/useWorkbench';
import type { DetailTab, PrChanges, PrKey, PrRow } from './types';

function isInteractiveTarget(target: EventTarget | null): boolean {
  return target instanceof Element && Boolean(target.closest('input, textarea, select, button, a, summary, [contenteditable="true"]'));
}

export default function App() {
  const workbench = useWorkbench();
  const [view, setView] = useState<'prs' | 'inbox'>('prs');
  const [search, setSearch] = useState('');
  const [highScoreOnly, setHighScoreOnly] = useState(false);
  const [sort, setSort] = useState<PrSort>(DEFAULT_PR_SORT);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [checked, setChecked] = useState<Set<string>>(new Set());
  const [active, setActive] = useState<PrKey | null>(workbench.selected);
  const [anchor, setAnchor] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<DetailTab>('overview');
  const [theme, setTheme] = useState<'dark' | 'light'>('dark');
  const [importOpen, setImportOpen] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const detailDialogRef = useRef<HTMLElement>(null);
  const detailOpen = Boolean(workbench.selected);

  useEffect(() => {
    if (!detailOpen) return;
    const previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    detailDialogRef.current?.focus();
    return () => previousFocus?.focus();
  }, [detailOpen]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.style.colorScheme = theme;
  }, [theme]);

  useEffect(() => {
    setChecked(new Set());
    setActive(null);
    setAnchor(null);
  }, [workbench.bootstrap?.active_profile, workbench.profileRevision]);

  useEffect(() => {
    setActive(workbench.selected);
  }, [workbench.selected]);

  useEffect(() => {
    const ids = new Set(workbench.rows.map(prId));
    setChecked((current) => {
      const next = new Set([...current].filter((id) => ids.has(id)));
      return next.size === current.size ? current : next;
    });
    setActive((current) => current && !ids.has(prId(current)) ? null : current);
    setAnchor((current) => current && !ids.has(current) ? null : current);
  }, [workbench.rows]);

  const filteredRows = useMemo(() => filterPrs(workbench.rows, { search, highScoreOnly }), [highScoreOnly, search, workbench.rows]);
  const groups = useMemo(() => groupPrs(filteredRows, 'status', sort), [filteredRows, sort]);
  const visibleRows = useMemo(() => groups.flatMap((group) => collapsed.has(group.key) ? [] : group.rows), [collapsed, groups]);
  const activeRow = workbench.rows.find((row) => samePr(row, active));
  const targetRows = checked.size > 0 ? workbench.rows.filter((row) => checked.has(prId(row))) : activeRow ? [activeRow] : [];
  const allPinned = targetRows.length > 0 && targetRows.every((row) => isFlagSet(row.pinned));
  const allOnBoard = targetRows.length > 0 && targetRows.every((row) => isFlagSet(row.on_board));
  const selectedRow = workbench.rows.find((row) => samePr(row, workbench.selected));
  const unread = workbench.inbox?.rows.filter((row) => row.unread).length ?? 0;
  const detailStale = Boolean(selectedRow?.head_sha && workbench.detail?.head_sha && selectedRow.head_sha !== workbench.detail.head_sha);

  function toggleRow(row: PrRow, value: boolean) {
    const id = prId(row);
    setChecked((current) => {
      const next = new Set(current);
      if (value) next.add(id);
      else next.delete(id);
      return next;
    });
    setActive(row);
    setAnchor(id);
  }

  function toggleGroup(rows: PrRow[], value: boolean) {
    setChecked((current) => {
      const next = new Set(current);
      for (const row of rows) {
        if (value) next.add(prId(row));
        else next.delete(prId(row));
      }
      return next;
    });
  }

  function toggleCollapsed(key: string) {
    setCollapsed((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  function selectRow(row: PrRow, modifiers: { toggle: boolean; range: boolean }) {
    const id = prId(row);
    setActive(row);
    if (modifiers.range) {
      const rangeAnchor = anchor ?? id;
      const anchorIndex = visibleRows.findIndex((candidate) => prId(candidate) === rangeAnchor);
      const targetIndex = visibleRows.findIndex((candidate) => samePr(candidate, row));
      setChecked((current) => {
        if (anchorIndex < 0 || targetIndex < 0) return new Set([id]);
        const next = new Set(current);
        const start = Math.min(anchorIndex, targetIndex);
        const end = Math.max(anchorIndex, targetIndex);
        for (const candidate of visibleRows.slice(start, end + 1)) next.add(prId(candidate));
        return next;
      });
      if (!anchor) setAnchor(rangeAnchor);
      return;
    }
    if (modifiers.toggle) {
      setChecked((current) => {
        const next = new Set(current);
        if (current.size === 0 && active && !samePr(active, row)) next.add(prId(active));
        if (next.has(id)) next.delete(id);
        else next.add(id);
        return next;
      });
      setAnchor(id);
      return;
    }
    setChecked(new Set());
    setAnchor(id);
    workbench.selectPr(row);
  }

  function activateRow(row: PrRow) {
    setActive(row);
    workbench.selectPr(row);
  }

  function clearSelection() {
    setChecked(new Set());
    setAnchor(null);
    if (checked.size === 0) {
      setActive(null);
      if (workbench.selected) workbench.closeDetail();
    }
  }

  function closeDetail() {
    setActive(null);
    workbench.closeDetail();
  }

  async function applyBatch(changes: PrChanges) {
    const keys = targetRows.map((row) => ({ repo: row.repo, number: row.number }));
    await workbench.batchUpdate(keys, changes);
  }

  function openTargets() {
    for (const row of targetRows) {
      const url = safeExternalUrl(row.url);
      if (url) window.open(url, '_blank', 'noopener,noreferrer');
    }
  }

  async function copyTargetLinks() {
    const links = targetRows.map((row) => safeExternalUrl(row.url)).filter((url): url is string => Boolean(url));
    if (!links.length) return;
    try {
      await navigator.clipboard.writeText(links.join('\n'));
    } catch {
      return;
    }
  }

  function reviewTargets() {
    for (const row of targetRows) void workbench.reviewPr(row);
  }

  function moveActive(delta: number) {
    if (!visibleRows.length || delta === 0) return;
    const currentIndex = visibleRows.findIndex((row) => samePr(row, active));
    const nextIndex = currentIndex < 0
      ? delta > 0 ? Math.min(delta - 1, visibleRows.length - 1) : Math.max(visibleRows.length + delta, 0)
      : Math.max(0, Math.min(visibleRows.length - 1, currentIndex + delta));
    setActive(visibleRows[nextIndex]);
  }

  function changeSort(column: PrSortColumn) {
    setSort((current) => nextPrSort(current, column));
  }

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !importOpen) {
        if (workbench.selected) {
          closeDetail();
        } else if (checked.size > 0) {
          setChecked(new Set());
          setAnchor(null);
        } else {
          setActive(null);
        }
        return;
      }
      if (importOpen || workbench.selected || view !== 'prs' || isInteractiveTarget(event.target) || event.ctrlKey || event.metaKey || event.altKey) return;
      if (event.key === '/' && !isInteractiveTarget(event.target)) {
        event.preventDefault();
        setView('prs');
        searchRef.current?.focus();
        return;
      }

      let delta = 0;
      if (event.key === 'ArrowDown') delta = 1;
      if (event.key === 'ArrowUp') delta = -1;
      if (event.key === 'PageDown') delta = Math.max(1, Math.floor((window.innerHeight - 140) / 24));
      if (event.key === 'PageUp') delta = -Math.max(1, Math.floor((window.innerHeight - 140) / 24));
      if (delta !== 0) {
        event.preventDefault();
        moveActive(delta);
        return;
      }
      if (event.key === 'Enter' && activeRow) {
        event.preventDefault();
        workbench.selectPr(activeRow);
      } else if (event.key.toLocaleLowerCase() === 'p' && targetRows.length) {
        event.preventDefault();
        void applyBatch({ pinned: !allPinned });
      } else if (event.key.toLocaleLowerCase() === 'o' && targetRows.length) {
        event.preventDefault();
        openTargets();
      } else if (['1', '2', '3'].includes(event.key) && targetRows.length) {
        event.preventDefault();
        void applyBatch({ priority: Number(event.key) });
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [active, activeRow, allPinned, anchor, checked, importOpen, targetRows, view, visibleRows, workbench]);

  if (workbench.session === 'loading') {
    return <main className="loading-screen"><Brand /><LoaderCircle className="spin" size={24} /><p>Opening your review workspace…</p></main>;
  }

  if (workbench.session === 'unauthenticated' || !workbench.bootstrap) {
    return <Login busy={workbench.pending.has('login')} error={workbench.loginError} onLogin={workbench.login} />;
  }

  const selected = workbench.selected;
  return (
    <div className="app-shell">
      <div className="app-background" inert={selected ? true : undefined} aria-hidden={selected ? true : undefined}>
        <TopBar
          bootstrap={workbench.bootstrap}
          view={view}
          unread={unread}
          pending={workbench.pending}
          connection={workbench.connection}
          theme={theme}
          search={search}
          highScoreOnly={highScoreOnly}
          searchRef={searchRef}
          onView={setView}
          onOperation={(key) => {
            if (key === 'refresh') void workbench.refresh();
            if (key === 'sync') void workbench.sync();
            if (key === 'sync-assigned') void workbench.syncAssigned();
          }}
          onImport={() => setImportOpen(true)}
          onProfile={(name) => void workbench.setProfile(name)}
          onTheme={() => setTheme((current) => current === 'dark' ? 'light' : 'dark')}
          onLogout={() => void workbench.logout()}
          onSearch={setSearch}
          onHighScoreOnly={() => setHighScoreOnly((current) => !current)}
        />
        {view === 'inbox' ? <InboxPanel inbox={workbench.inbox} loading={workbench.inboxLoading} pending={workbench.pending} onRefresh={(options) => void workbench.refreshInbox(options)} onRead={(row) => void workbench.markInboxRead(row)} onReadAll={() => void workbench.markAllInboxRead()} onAddReview={(row) => void workbench.addInboxReview(row)} /> : (
          <main className="workbench">
            <section className="list-pane" aria-label="Pull request queue">
              <PrTable
                groups={groups}
                selected={active}
                checked={checked}
                collapsed={collapsed}
                loading={workbench.rowsLoading}
                sort={sort}
                onSort={changeSort}
                onSelect={selectRow}
                onActivate={activateRow}
                onCheck={toggleRow}
                onCheckGroup={toggleGroup}
                onToggleGroup={toggleCollapsed}
                onUpdate={(row, changes) => void workbench.updatePr(row, changes)}
              />
              {targetRows.length > 0 && <div className="batch-bar" aria-label="Selected pull request actions">
                <span className="batch-bar__count"><CheckSquare2 size={13} /><strong>{targetRows.length}</strong> selected</span>
                <button className="button button--small" onClick={() => void applyBatch({ pinned: !allPinned })} disabled={workbench.pending.has('batch')}>{allPinned ? 'Unpin' : 'Pin'}</button>
                <button className="button button--small" onClick={() => void applyBatch({ on_board: !allOnBoard })} disabled={workbench.pending.has('batch')}>{allOnBoard ? 'Remove from board' : 'Add to board'}</button>
                <label><span className="sr-only">Set selected status</span><select value="" onChange={(event) => event.target.value && void applyBatch({ status: event.target.value as PrChanges['status'] })} disabled={workbench.pending.has('batch')}><option value="" disabled>Set status</option><option value="pending">Pending</option><option value="reviewed">Reviewed</option><option value="rejected">Rejected</option></select><ChevronDown size={11} /></label>
                <label><span className="sr-only">Set selected priority</span><select value="" onChange={(event) => event.target.value && void applyBatch({ priority: Number(event.target.value) })} disabled={workbench.pending.has('batch')}><option value="" disabled>Priority</option>{PRIORITIES.map((priority) => <option key={priority} value={priority}>{priority === 0 ? 'Clear' : `P${priority - 1}`}</option>)}</select><ChevronDown size={11} /></label>
                <button className="button button--small" aria-label="Review selected pull requests" onClick={reviewTargets}>Review</button>
                <button className="button button--small" onClick={() => void copyTargetLinks()}>Copy links</button>
                <button className="button button--small" onClick={openTargets}>Open</button>
                <button className="icon-button" aria-label="Clear selected pull requests" title="Clear selection" onClick={clearSelection}><X size={13} /></button>
              </div>}
              <footer className="list-footer">
                <span><span className={`status-dot status-dot--${workbench.connection === 'connected' ? 'good' : 'warn'}`} />{workbench.connection === 'connected' ? 'Live updates on' : 'Live updates reconnecting'}<span className="status-hints"> · ↑/↓ move · Enter details · Ctrl/Shift+click multi-select · / search</span></span>
                <span>{workbench.rows.length} PRs · v{workbench.bootstrap.version} · {workbench.bootstrap.repos_count} repositories</span>
              </footer>
            </section>
          </main>
        )}
      </div>
      {selected && (
        <div className="detail-overlay" onClick={(event) => {
          if (event.target === event.currentTarget) closeDetail();
        }}>
          <section
            ref={detailDialogRef}
            className="detail-overlay__dialog"
            role="dialog"
            aria-modal="true"
            aria-label={`Pull request details for ${selected.repo} #${selected.number}`}
            tabIndex={-1}
          >
            <DetailPanel
              detail={workbench.detail}
              loading={workbench.detailLoading}
              error={workbench.detailError}
              activeTab={activeTab}
              kimiEnabled={workbench.bootstrap.kimi_enabled}
              language={workbench.bootstrap.language}
              theme={theme}
              pending={workbench.pending}
              stale={detailStale}
              status={selectedRow?.status ?? 'pending'}
              focused={false}
              onToggleFocus={() => undefined}
              onTab={setActiveTab}
              onClose={closeDetail}
              onPatch={(changes) => selected && void workbench.updatePr(selected, changes)}
              onRefresh={() => {
                if (!selected) return;
                if (workbench.detailError && !workbench.detail) void workbench.loadDetail(selected);
                else void workbench.refreshPr(selected);
              }}
              onReview={() => selected && void workbench.reviewPr(selected)}
            />
          </section>
        </div>
      )}
      {importOpen && <ImportDialog busy={workbench.pending.has('import')} onClose={() => setImportOpen(false)} onImport={workbench.importPr} />}
      <ToastStack toasts={workbench.toasts} onDismiss={workbench.dismissToast} />
    </div>
  );
}
