import {
  ArrowUpRight,
  Check,
  ChevronDown,
  ChevronRight,
  GitPullRequest,
  MessageSquare,
  Pin,
  Plus,
  Square,
  SquareCheck,
  X,
} from 'lucide-react';
import { useEffect, useRef } from 'react';
import type { KeyboardEvent, MouseEvent } from 'react';
import type { PrChanges, PrKey, PrRow } from '../types';
import type { PrGroup, PrSort, PrSortColumn } from '../lib/utils';
import { formatCompactNumber, formatMetric, formatRelativeTimeCompact, importanceScore, isFlagSet, personName, parseFlexibleList, prId, qualityScore, safeExternalUrl, scoreTone } from '../lib/utils';
import { Avatar } from './Avatar';

interface RowClickModifiers {
  toggle: boolean;
  range: boolean;
}

interface PrTableProps {
  groups: PrGroup[];
  selected: PrKey | null;
  checked: Set<string>;
  collapsed: Set<string>;
  loading: boolean;
  sort: PrSort;
  onSort: (column: PrSortColumn) => void;
  onSelect: (row: PrRow, modifiers: RowClickModifiers) => void;
  onActivate: (row: PrRow) => void;
  onCheck: (row: PrRow, checked: boolean) => void;
  onCheckGroup: (rows: PrRow[], checked: boolean) => void;
  onToggleGroup: (key: string) => void;
  onUpdate: (row: PrRow, changes: PrChanges) => void;
}

const columns: Array<{ id: PrSortColumn; label: string; width?: number; title?: string }> = [
  { id: 'priority', label: 'P', width: 28, title: 'Priority' },
  { id: 'num', label: '#', width: 60, title: 'Pull request number' },
  { id: 'title', label: 'Title' },
  { id: 'author', label: 'Author', width: 110 },
  { id: 'assignees', label: 'Assignee', width: 110 },
  { id: 'turn', label: 'Turn', width: 42 },
  { id: 'review', label: 'Rev', width: 84, title: 'Review decision' },
  { id: 'ci', label: 'CI', width: 40, title: 'CI status' },
  { id: 'size', label: 'Size', width: 44 },
  { id: 'changes', label: '+/-', width: 76, title: 'Changed lines' },
  { id: 'importance', label: 'Imp', width: 44, title: 'Importance score' },
  { id: 'score', label: 'Quality', width: 56, title: 'Quality score' },
  { id: 'upd', label: 'Upd', width: 48, title: 'Recently updated' },
];

function statusClass(status: string | null | undefined): string {
  const value = (status ?? '').toLowerCase();
  if (['success', 'approved', 'passing', 'completed', 'reviewed'].some((item) => value.includes(item))) return 'good';
  if (['fail', 'reject', 'error', 'changes'].some((item) => value.includes(item))) return 'bad';
  if (['pending', 'running', 'progress', 'required', 'review'].some((item) => value.includes(item))) return 'warn';
  return 'neutral';
}

function priorityBadge(priority: number): string {
  if (priority === 1) return 'P0';
  if (priority === 2) return 'P1';
  if (priority === 3) return 'P2';
  return '';
}

function stop(event: MouseEvent) {
  event.stopPropagation();
}

export function PrTable({ groups, selected, checked, collapsed, loading, sort, onSort, onSelect, onActivate, onCheck, onCheckGroup, onToggleGroup, onUpdate }: PrTableProps) {
  const rowRefs = useRef(new Map<string, HTMLTableRowElement>());
  const selectedId = selected ? prId(selected) : null;

  useEffect(() => {
    if (!selectedId) return;
    rowRefs.current.get(selectedId)?.scrollIntoView?.({ block: 'nearest' });
  }, [selectedId]);

  function keyboardSelect(event: KeyboardEvent<HTMLTableRowElement>, row: PrRow) {
    if (event.target !== event.currentTarget) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      event.stopPropagation();
      onActivate(row);
    } else if (event.key === ' ') {
      event.preventDefault();
      event.stopPropagation();
      onSelect(row, { toggle: true, range: false });
    }
  }

  if (loading && groups.length === 0) {
    return <div className="table-loading" aria-label="Loading pull requests">{Array.from({ length: 9 }, (_, index) => <div className="skeleton-row" key={index}><span /><span /><span /></div>)}</div>;
  }

  if (groups.length === 0) {
    return <div className="empty-state"><span className="empty-state__icon"><GitPullRequest size={24} /></span><h3>No pull requests found</h3><p>Try a different search or filter, or import a PR to start reviewing.</p></div>;
  }

  const firstRow = groups.find((group) => !collapsed.has(group.key) && group.rows.length > 0)?.rows[0];

  return (
    <div className="pr-groups table-scroll">
      <table className="pr-table">
        <caption className="sr-only">Pull requests grouped by status</caption>
        <colgroup>
          <col className="check-column" />
          {columns.map((column) => <col key={column.id} style={column.width ? { width: column.width } : undefined} />)}
        </colgroup>
        <thead>
          <tr>
            <th className="check-cell"><span className="sr-only">Select</span></th>
            {columns.map((column) => {
              const active = sort.column === column.id;
              return (
                <th key={column.id} className={`column-${column.id}`} title={column.title} aria-sort={active ? (sort.ascending ? 'ascending' : 'descending') : 'none'}>
                  <button className="sort-button" onClick={() => onSort(column.id)} title={`Sort by ${column.title ?? column.label}`}>
                    <span>{column.label}</span>{active && <span aria-hidden="true">{sort.ascending ? '▲' : '▼'}</span>}
                  </button>
                </th>
              );
            })}
          </tr>
        </thead>
        {groups.map((group) => {
          const isCollapsed = collapsed.has(group.key);
          const allChecked = group.rows.length > 0 && group.rows.every((row) => checked.has(prId(row)));
          const someChecked = group.rows.some((row) => checked.has(prId(row)));
          return (
            <tbody key={group.key}>
              <tr className="pr-group__row">
                <th className="pr-group__header" colSpan={columns.length + 1}>
                  <div>
                    <button className="group-collapse" onClick={() => onToggleGroup(group.key)} aria-expanded={!isCollapsed}>
                      {isCollapsed ? <ChevronRight size={12} /> : <ChevronDown size={12} />}
                      <strong>{group.label}</strong><span>{group.rows.length}</span>
                    </button>
                    <button className="group-check icon-button" aria-label={`${allChecked ? 'Clear' : 'Select'} ${group.label}`} onClick={() => onCheckGroup(group.rows, !allChecked)}>
                      {allChecked ? <SquareCheck size={13} /> : someChecked ? <Check size={12} /> : <Square size={13} />}
                    </button>
                  </div>
                </th>
              </tr>
              {!isCollapsed && group.rows.map((row) => {
                const id = prId(row);
                const quality = qualityScore(row);
                const importance = importanceScore(row);
                const pinned = isFlagSet(row.pinned);
                const onBoard = isFlagSet(row.on_board);
                const rejected = row.status === 'rejected';
                const assignees = parseFlexibleList(row.assignees).map(personName);
                const organizations = parseFlexibleList(row.author_orgs).map(personName);
                const url = safeExternalUrl(row.url);
                return (
                  <tr
                    key={id}
                    ref={(element) => {
                      if (element) rowRefs.current.set(id, element);
                      else rowRefs.current.delete(id);
                    }}
                    className={`pr-row ${selectedId === id ? 'is-selected' : ''} ${checked.has(id) ? 'is-checked' : ''}`}
                    onClick={(event) => onSelect(row, { toggle: event.ctrlKey || event.metaKey, range: event.shiftKey })}
                    onKeyDown={(event) => keyboardSelect(event, row)}
                    tabIndex={selectedId === id || (!selectedId && firstRow && prId(firstRow) === id) ? 0 : -1}
                    aria-selected={selectedId === id}
                    aria-label={`${row.repo} #${row.number}: ${row.title}`}
                  >
                    <td className="check-cell" onClick={stop}>
                      <label className="row-checkbox"><input type="checkbox" checked={checked.has(id)} onChange={(event) => onCheck(row, event.target.checked)} aria-label={`Select ${row.repo} #${row.number}`} /><span /></label>
                    </td>
                    <td className={`priority-cell priority-cell--${row.priority}`}>{priorityBadge(row.priority)}</td>
                    <td className="number-cell">
                      {url ? <a className="pr-number" href={url} target="_blank" rel="noreferrer" onClick={stop} title="Open in browser">#{row.number}</a> : <span className="pr-number">#{row.number}</span>}
                    </td>
                    <td className="pr-title-cell" title={row.title}>
                      <div className="pr-title-line">
                        {pinned && <span className="pr-flag pr-flag--pinned" title="Pinned" />}
                        {onBoard && <span className="pr-flag pr-flag--board" title="On board" />}
                        <span className="pr-title">{row.title}</span>
                      </div>
                    </td>
                    <td>
                      <div className="pr-author" title={row.author}><Avatar name={row.author} size="sm" /><span>{row.author}</span>{organizations.slice(0, 2).map((organization) => <Avatar key={organization} name={organization} kind="org" size="sm" className="org-avatar" />)}</div>
                    </td>
                    <td className="assignee-cell" title={assignees.join(', ')}>{assignees.join(', ')}</td>
                    <td className="turn-cell">{row.turn && <span className={`turn-badge turn-badge--${row.turn}`}>{row.turn}</span>}</td>
                    <td className="review-cell" title={row.review_decision ?? ''}>
                      {row.review_decision === 'approved' && <Check className="review-icon review-icon--good" size={13} aria-label="Approved" />}
                      {row.review_decision === 'changes_requested' && <span className="review-icon review-icon--bad" aria-label="Changes requested">!</span>}
                      {row.review_decision === 'commented' && <MessageSquare className="review-icon" size={12} aria-label="Commented" />}
                      {row.review_decision === 'failed' && <X className="review-icon review-icon--bad" size={13} aria-label="Review failed" />}
                    </td>
                    <td className="ci-cell" title={row.ci_status ? `CI: ${row.ci_status}` : 'No CI'}>{row.ci_status && <span className={`ci-dot ci-dot--${statusClass(row.ci_status)}`} />}</td>
                    <td className="size-cell">{row.size_label && <span className={`size-badge size-badge--${row.size_label.toLowerCase()}`}>{row.size_label}</span>}</td>
                    <td className="changes-cell" title={`${row.additions} additions, ${row.deletions} deletions`}><span className="diff-add">+{formatCompactNumber(row.additions)}</span><span className="diff-separator">/</span><span className="diff-del">-{formatCompactNumber(row.deletions)}</span></td>
                    <td className={`metric-cell ${importance === null ? '' : `score-text--${scoreTone(importance)}`}`} title="Importance score">{importance === null ? '' : formatMetric(importance)}</td>
                    <td className={`metric-cell ${quality === null ? '' : `score-text--${scoreTone(quality)}`}`} title="Quality score">{quality === null ? '' : formatMetric(quality)}</td>
                    <td className="updated-cell" title={row.updated_at}>
                      <span>{formatRelativeTimeCompact(row.updated_at)}</span>
                      <span className="row-quick-actions">
                        {url && <a className="icon-button" href={url} target="_blank" rel="noreferrer" aria-label={`Open ${row.repo} #${row.number} in browser`} title="Open in browser" onClick={stop}><ArrowUpRight size={11} /></a>}
                        <button className="icon-button" title={pinned ? 'Unpin pull request' : 'Pin pull request'} aria-label={pinned ? `Unpin ${row.repo} #${row.number}` : `Pin ${row.repo} #${row.number}`} onClick={(event) => { stop(event); onUpdate(row, { pinned: !pinned }); }}><Pin size={11} /></button>
                        <button className="icon-button" title={onBoard ? 'Remove from board' : 'Add to board'} aria-label={`${onBoard ? 'Remove from board' : 'Add to board'} ${row.repo} #${row.number}`} onClick={(event) => { stop(event); onUpdate(row, { on_board: !onBoard }); }}>{onBoard ? <X size={11} /> : <Plus size={11} />}</button>
                        <button className="icon-button" title={rejected ? 'Restore pull request' : 'Skip pull request'} aria-label={`${rejected ? 'Restore' : 'Skip'} ${row.repo} #${row.number}`} onClick={(event) => { stop(event); onUpdate(row, { status: rejected ? 'pending' : 'rejected' }); }}><X size={11} /></button>
                      </span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          );
        })}
      </table>
    </div>
  );
}
