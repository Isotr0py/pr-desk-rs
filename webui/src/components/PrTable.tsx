import {
  ArrowDown,
  ArrowUp,
  ArrowUpRight,
  Check,
  ChevronDown,
  ChevronRight,
  CircleDot,
  GitPullRequest,
  Pin,
  Plus,
  Square,
  SquareCheck,
  X,
} from 'lucide-react';
import { useState } from 'react';
import type { KeyboardEvent, MouseEvent } from 'react';
import type { PrKey, PrRow, WorkbenchViewState } from '../types';
import type { PrGroup } from '../lib/utils';
import { formatCompactNumber, formatRelativeTime, importanceScore, isFlagSet, personName, parseFlexibleList, prId, priorityLabel, qualityScore, reviewActivity, safeExternalUrl } from '../lib/utils';
import { loadingView, readyView } from '../state/viewState';
import { AsyncSection } from './AsyncSection';
import { Avatar } from './Avatar';
import { ScoreValue } from './ScoreValue';

export interface RowSelectionModifiers {
  ctrl: boolean;
  shift: boolean;
}

interface PrTableProps {
  groups: PrGroup[];
  selected: PrKey | null;
  focused?: PrKey | null;
  checked: Set<string>;
  loading: boolean;
  view?: WorkbenchViewState;
  onSelect: (row: PrRow, modifiers: RowSelectionModifiers) => void;
  onFocusRow?: (row: PrRow) => void;
  onCheck: (row: PrRow, checked: boolean) => void;
  onCheckGroup: (rows: PrRow[], checked: boolean) => void;
  onPin: (row: PrRow) => void;
  onBoard?: (row: PrRow) => void;
  onReject?: (row: PrRow) => void;
  onRetry?: () => void;
  collapsed?: Set<string>;
  onToggleCollapsed?: (key: string) => void;
}

export function statusClass(status: string | null | undefined): string {
  const value = (status ?? '').toLowerCase();
  if (value === 'open') return 'good';
  if (['success', 'approved', 'passing', 'completed', 'reviewed'].some((item) => value.includes(item))) return 'good';
  if (['fail', 'reject', 'error', 'changes', 'closed'].some((item) => value.includes(item))) return 'bad';
  if (value === 'merged') return 'merged';
  if (['pending', 'running', 'progress', 'required', 'review'].some((item) => value.includes(item))) return 'warn';
  return 'neutral';
}

function stop(event: MouseEvent) {
  event.stopPropagation();
}

export function PrTable({ groups, selected, focused, checked, loading, view, onSelect, onFocusRow, onCheck, onCheckGroup, onPin, onBoard, onReject, onRetry, collapsed: controlledCollapsed, onToggleCollapsed }: PrTableProps) {
  const [localCollapsed, setLocalCollapsed] = useState<Set<string>>(new Set());
  const collapsed = controlledCollapsed ?? localCollapsed;

  function toggleCollapsed(key: string) {
    if (onToggleCollapsed) {
      onToggleCollapsed(key);
      return;
    }
    setLocalCollapsed((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  function keyboardSelect(event: KeyboardEvent<HTMLTableRowElement>, row: PrRow) {
    if (event.key === 'Enter' && event.target === event.currentTarget) {
      event.preventDefault();
      onSelect(row, { ctrl: false, shift: false });
    }
  }

  const state = view ?? (loading && groups.length === 0 ? loadingView(false) : readyView(groups.length > 0));
  const skeleton = <div className="table-loading" aria-label="Loading pull requests">{Array.from({ length: 9 }, (_, index) => <div className="skeleton-row" key={index}><span /><span /><span /></div>)}</div>;
  const firstRow = groups.find((group) => !collapsed.has(group.key))?.rows[0];

  return (
    <AsyncSection
      state={state}
      loading={skeleton}
      emptyTitle="No pull requests found"
      emptyHint="Try a different search or filter, or import a PR to start reviewing."
      emptyIcon={<GitPullRequest size={28} />}
      onRetry={onRetry}
    >
      <div className="pr-groups">
        {groups.map((group) => {
          const isCollapsed = collapsed.has(group.key);
          const allChecked = group.rows.length > 0 && group.rows.every((row) => checked.has(prId(row)));
          const someChecked = group.rows.some((row) => checked.has(prId(row)));
          return (
            <section className="pr-group" key={group.key}>
              <div className="pr-group__header">
                <button className="group-collapse" onClick={() => toggleCollapsed(group.key)} aria-expanded={!isCollapsed}>
                  {isCollapsed ? <ChevronRight size={14} /> : <ChevronDown size={14} />}
                  <strong>{group.label}</strong><span>{group.rows.length}</span>
                </button>
                <button className="group-check icon-button" aria-label={`${allChecked ? 'Clear' : 'Select'} ${group.label}`} onClick={() => onCheckGroup(group.rows, !allChecked)}>
                  {allChecked ? <SquareCheck size={16} /> : someChecked ? <Check size={15} /> : <Square size={16} />}
                </button>
              </div>
              {!isCollapsed && (
                <div className="table-scroll">
                  <table className="pr-table">
                    <thead><tr><th className="check-cell"><span className="sr-only">Select</span></th><th>Pull request</th><th>Status</th><th>CI / review</th><th className="score-cell" title="Importance score">Imp</th><th className="score-cell" title="Quality score">Quality</th><th>Updated</th><th className="pin-cell"><span className="sr-only">Actions</span></th></tr></thead>
                    <tbody>
                      {group.rows.map((row) => {
                        const id = prId(row);
                        const quality = qualityScore(row);
                        const importance = importanceScore(row);
                        const pinned = isFlagSet(row.pinned);
                        const isOnBoard = isFlagSet(row.on_board);
                        const rejected = row.status === 'rejected';
                        const assignees = parseFlexibleList(row.assignees);
                        const organizations = parseFlexibleList(row.author_orgs).map(personName);
                        const activity = reviewActivity(row);
                        const url = safeExternalUrl(row.url);
                        const isFocused = focused ? focused.repo === row.repo && Number(focused.number) === Number(row.number) : firstRow === row;
                        return (
                          <tr
                            key={id}
                            data-pr-id={id}
                            className={`${selected && selected.repo === row.repo && Number(selected.number) === Number(row.number) ? 'is-selected' : ''} ${checked.has(id) ? 'is-checked' : ''}`}
                            onClick={(event) => {
                              onFocusRow?.(row);
                              onSelect(row, { ctrl: event.ctrlKey || event.metaKey, shift: event.shiftKey });
                            }}
                            onFocus={() => onFocusRow?.(row)}
                            onKeyDown={(event) => keyboardSelect(event, row)}
                            tabIndex={isFocused ? 0 : -1}
                            aria-selected={Boolean(selected && selected.repo === row.repo && Number(selected.number) === Number(row.number))}
                            aria-label={`${row.repo} #${row.number}: ${row.title}`}
                          >
                            <td className="check-cell" onClick={stop}><label className="row-checkbox"><input type="checkbox" checked={checked.has(id)} onChange={(event) => onCheck(row, event.target.checked)} aria-label={`Select ${row.repo} #${row.number}`} /><span /></label></td>
                            <td className="pr-main-cell">
                              <div className="pr-title-line">
                                {row.priority > 0 && <span className={`priority-badge priority-badge--${row.priority}`} title={row.priority === 1 ? 'Most urgent' : `Priority ${priorityLabel(row.priority)}`}>{priorityLabel(row.priority)}</span>}
                                {pinned && <Pin size={12} className="pin-indicator" aria-label="Pinned" />}
                                <span className="pr-title pr-title--two-line">{row.title}</span>
                              </div>
                              <div className="pr-meta">
                                <span className="pr-repo pr-repo-mobile"><Avatar name={row.repo.split('/')[0]} kind="org" size="sm" />{row.repo}</span>
                                {url ? <a className="pr-number" href={url} target="_blank" rel="noreferrer" onClick={stop} aria-label={`Open ${row.repo} #${row.number} on GitHub`}>#{row.number}</a> : <span className="pr-number">#{row.number}</span>}
                                <span className="pr-author"><Avatar name={row.author} size="sm" />by {row.author || 'Unknown'}</span>
                                {row.role && <span className="role-label">{row.role}</span>}
                                {assignees.length > 0 && <span title={`Assigned to ${assignees.map(personName).join(', ')}`}>→ {assignees.map(personName).join(', ')}</span>}
                                {row.turn && <span className={`turn-badge turn-badge--${row.turn}`}>{row.turn}</span>}
                                {row.size_label && <span className={`size-badge size-badge--${row.size_label.toLowerCase()}`}>{row.size_label}</span>}
                                {organizations.length > 0 && <span className="org-label" title={organizations.join(', ')}>{organizations.length > 2 ? `${organizations[0]} +${organizations.length - 1}` : organizations.join(', ')}</span>}
                                {activity > 0 && <span title="GitHub review count">{activity} reviews</span>}
                              </div>
                            </td>
                            <td><span className={`status-badge status-badge--${statusClass(row.status)}`}><CircleDot size={11} />{row.status || 'pending'}</span>{isOnBoard && <span className="board-label">On board</span>}</td>
                            <td><div className="ci-review"><span className={`ci-label ci-label--${statusClass(row.ci_status)}`}><span className="status-dot" />{row.ci_status || 'No CI'}</span><span className={`review-label review-label--${statusClass(row.review_decision)}`}>{row.review_decision || 'No review'}</span></div></td>
                            <td className="score-cell"><ScoreValue value={importance} label="Importance score" /></td>
                            <td className="score-cell"><ScoreValue value={quality} label="Quality score" /></td>
                            <td className="updated-cell" title={row.updated_at}><span>{formatRelativeTime(row.updated_at)}</span><span className="diff-size" title={`${row.additions} additions, ${row.deletions} deletions`}><ArrowUp size={10} />{formatCompactNumber(row.additions)} <ArrowDown size={10} />{formatCompactNumber(row.deletions)}</span></td>
                            <td className="pin-cell"><div className="row-actions">
                              {url && <a className="icon-button row-action" href={url} target="_blank" rel="noreferrer" onClick={stop} title="Open on GitHub" aria-label={`Open ${row.repo} #${row.number} on GitHub in a new tab`}><ArrowUpRight size={14} /></a>}
                              <button className={`icon-button row-action ${pinned ? 'is-pinned' : ''}`} title={pinned ? 'Unpin pull request' : 'Pin pull request'} aria-label={pinned ? `Unpin ${row.repo} #${row.number}` : `Pin ${row.repo} #${row.number}`} onClick={(event) => { stop(event); onPin(row); }}><Pin size={14} /></button>
                              {onBoard && <button className={`icon-button row-action ${isOnBoard ? 'is-active' : ''}`} title={isOnBoard ? 'Remove from board' : 'Add to board'} aria-label={`${isOnBoard ? 'Remove from board' : 'Add to board'} ${row.repo} #${row.number}`} onClick={(event) => { stop(event); onBoard(row); }}><Plus size={14} /></button>}
                              {onReject && <button className="icon-button row-action row-action--danger" title={rejected ? 'Restore pull request' : 'Skip pull request'} aria-label={`${rejected ? 'Restore' : 'Skip'} ${row.repo} #${row.number}`} onClick={(event) => { stop(event); onReject(row); }}><X size={14} /></button>}
                            </div></td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </section>
          );
        })}
      </div>
    </AsyncSection>
  );
}
