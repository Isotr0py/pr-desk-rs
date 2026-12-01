import {
  ArrowDown,
  ArrowUp,
  Check,
  ChevronDown,
  ChevronRight,
  CircleDot,
  GitPullRequest,
  Pin,
  Square,
  SquareCheck,
} from 'lucide-react';
import { useState } from 'react';
import type { KeyboardEvent, MouseEvent } from 'react';
import type { PrKey, PrRow } from '../types';
import type { PrGroup } from '../lib/utils';
import { formatCompactNumber, formatMetric, formatRelativeTime, importanceScore, isFlagSet, personName, parseFlexibleList, prId, qualityScore, scoreTone } from '../lib/utils';
import { Avatar } from './Avatar';

interface PrTableProps {
  groups: PrGroup[];
  selected: PrKey | null;
  checked: Set<string>;
  loading: boolean;
  onSelect: (row: PrRow) => void;
  onCheck: (row: PrRow, checked: boolean) => void;
  onCheckGroup: (rows: PrRow[], checked: boolean) => void;
  onPin: (row: PrRow) => void;
}

function statusClass(status: string | null | undefined): string {
  const value = (status ?? '').toLowerCase();
  if (['success', 'approved', 'passing', 'completed', 'reviewed'].some((item) => value.includes(item))) return 'good';
  if (['fail', 'reject', 'error', 'changes'].some((item) => value.includes(item))) return 'bad';
  if (['pending', 'running', 'progress', 'required', 'review'].some((item) => value.includes(item))) return 'warn';
  return 'neutral';
}

function stop(event: MouseEvent) {
  event.stopPropagation();
}

export function PrTable({ groups, selected, checked, loading, onSelect, onCheck, onCheckGroup, onPin }: PrTableProps) {
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());

  function toggleCollapsed(key: string) {
    setCollapsed((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  function keyboardSelect(event: KeyboardEvent<HTMLTableRowElement>, row: PrRow) {
    if (event.key === 'Enter' && event.target === event.currentTarget) onSelect(row);
  }

  if (loading && groups.length === 0) {
    return <div className="table-loading" aria-label="Loading pull requests">{Array.from({ length: 9 }, (_, index) => <div className="skeleton-row" key={index}><span /><span /><span /></div>)}</div>;
  }

  if (groups.length === 0) {
    return <div className="empty-state"><span className="empty-state__icon"><GitPullRequest size={28} /></span><h3>No pull requests found</h3><p>Try a different search or filter, or import a PR to start reviewing.</p></div>;
  }

  return (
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
                  <thead><tr><th className="check-cell"><span className="sr-only">Select</span></th><th>Pull request</th><th>Status</th><th>CI / review</th><th className="score-cell" title="Importance score">Imp</th><th className="score-cell" title="Quality score">Rev</th><th>Updated</th><th className="pin-cell"><span className="sr-only">Pin</span></th></tr></thead>
                  <tbody>
                    {group.rows.map((row) => {
                      const id = prId(row);
                      const quality = qualityScore(row);
                      const importance = importanceScore(row);
                      const pinned = isFlagSet(row.pinned);
                      const onBoard = isFlagSet(row.on_board);
                      const assignees = parseFlexibleList(row.assignees);
                      return (
                        <tr
                          key={id}
                          className={`${selected && selected.repo === row.repo && selected.number === row.number ? 'is-selected' : ''} ${checked.has(id) ? 'is-checked' : ''}`}
                          onClick={() => onSelect(row)}
                          onKeyDown={(event) => keyboardSelect(event, row)}
                          tabIndex={0}
                          aria-label={`${row.repo} #${row.number}: ${row.title}`}
                        >
                          <td className="check-cell" onClick={stop}><label className="row-checkbox"><input type="checkbox" checked={checked.has(id)} onChange={(event) => onCheck(row, event.target.checked)} aria-label={`Select ${row.repo} #${row.number}`} /><span /></label></td>
                          <td className="pr-main-cell">
                            <div className="pr-title-line">
                              {pinned && <Pin size={12} className="pin-indicator" aria-label="Pinned" />}
                              <span className="pr-title pr-title--two-line">{row.title}</span>
                            </div>
                            <div className="pr-meta"><span className="pr-repo pr-repo-mobile"><Avatar name={row.repo.split('/')[0]} kind="org" size="sm" />{row.repo} </span><span className="pr-number">#{row.number}</span><span className="pr-author"><Avatar name={row.author} size="sm" />by {row.author}</span>{row.role && <span className="role-label">{row.role}</span>}{assignees.length > 0 && <span title={`Assigned to ${assignees.map(personName).join(', ')}`}>→ {assignees.map(personName).join(', ')}</span>}</div>
                          </td>
                          <td><span className={`status-badge status-badge--${statusClass(row.status)}`}><CircleDot size={11} />{row.status || 'pending'}</span>{onBoard && <span className="board-label">On board</span>}</td>
                          <td><div className="ci-review"><span className={`ci-label ci-label--${statusClass(row.ci_status)}`}><span className="status-dot" />{row.ci_status || 'No CI'}</span><span className={`review-label review-label--${statusClass(row.review_decision)}`}>{row.review_decision || 'No review'}</span></div></td>
                          <td className="score-cell"><span className={`score score--${scoreTone(importance ?? 0)}`} title="Importance score">{formatMetric(importance)}</span></td>
                          <td className="score-cell"><span className={`score score--${scoreTone(quality ?? 0)}`} title="Quality score">{formatMetric(quality)}</span></td>
                          <td className="updated-cell" title={row.updated_at}><span>{formatRelativeTime(row.updated_at)}</span><span className="diff-size" title={`${row.additions} additions, ${row.deletions} deletions`}><ArrowUp size={10} />{formatCompactNumber(row.additions)} <ArrowDown size={10} />{formatCompactNumber(row.deletions)}</span></td>
                          <td className="pin-cell"><button className={`icon-button pin-button ${pinned ? 'is-pinned' : ''}`} title={pinned ? 'Unpin pull request' : 'Pin pull request'} aria-label={pinned ? `Unpin ${row.repo} #${row.number}` : `Pin ${row.repo} #${row.number}`} onClick={(event) => { stop(event); onPin(row); }}><Pin size={14} /></button></td>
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
  );
}
