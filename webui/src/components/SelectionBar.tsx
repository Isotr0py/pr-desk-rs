import { CheckSquare2, ChevronDown, Copy, ExternalLink, FolderInput, Play, Trash2, X } from 'lucide-react';
import type { PrChanges, PrKey, PrRow } from '../types';
import { isFlagSet, PRIORITIES, prId, priorityDescription, samePr } from '../lib/utils';

interface SelectionBarProps {
  rows: PrRow[];
  checked: Set<string>;
  selected: PrKey | null;
  activeProfile: string;
  pending: Set<string>;
  onBatch: (keys: PrKey[], changes: PrChanges) => void;
  onReview: (keys: PrKey[]) => void;
  onCopyLinks: (keys: PrKey[]) => void;
  onCopyProfile: (keys: PrKey[]) => void;
  onDelete: (keys: PrKey[]) => void;
  onOpen: (keys: PrKey[]) => void;
  onClear: () => void;
}

export function SelectionBar({ rows, checked, selected, activeProfile, pending, onBatch, onReview, onCopyLinks, onCopyProfile, onDelete, onOpen, onClear }: SelectionBarProps) {
  const targets = checked.size > 0
    ? rows.filter((row) => checked.has(prId(row)))
    : selected ? rows.filter((row) => samePr(row, selected)) : [];
  if (!targets.length) return null;
  const keys = targets.map(({ repo, number }) => ({ repo, number }));
  const allPinned = targets.every((row) => isFlagSet(row.pinned));
  const allOnBoard = targets.every((row) => isFlagSet(row.on_board));
  const allRejected = targets.every((row) => row.status === 'rejected');
  const disabled = pending.has('batch');
  const localOnlyTitle = activeProfile === 'local' ? 'Delete selected pull requests' : 'Delete is available only in the local profile';

  return (
    <div className="batch-bar" aria-label={`${targets.length} selected pull requests`}>
      <span><CheckSquare2 size={15} /><strong>{targets.length}</strong> selected</span>
      <label><span className="sr-only">Set selected priority</span><select value="" onChange={(event) => event.target.value && onBatch(keys, { priority: Number(event.target.value) })} disabled={disabled}><option value="" disabled>Priority</option>{PRIORITIES.map((priority) => <option key={priority} value={priority}>{priorityDescription(priority)}</option>)}</select><ChevronDown size={12} /></label>
      <label><span className="sr-only">Set selected status</span><select aria-label="Set selected status" value="" onChange={(event) => event.target.value && onBatch(keys, { status: event.target.value as PrChanges['status'] })} disabled={disabled}><option value="" disabled>Set status</option><option value="pending">Pending</option><option value="reviewed">Reviewed</option><option value="rejected">Rejected</option></select><ChevronDown size={12} /></label>
      <button className="button button--small" onClick={() => onBatch(keys, { pinned: !allPinned })} disabled={disabled}>{allPinned ? 'Unpin' : 'Pin'}</button>
      <button className="button button--small" onClick={() => onBatch(keys, { on_board: !allOnBoard })} disabled={disabled}>{allOnBoard ? 'Remove from board' : 'Add to board'}</button>
      <button className="button button--small" onClick={() => onBatch(keys, { status: allRejected ? 'pending' : 'rejected' })} disabled={disabled}>{allRejected ? 'Restore' : 'Skip'}</button>
      <button className="button button--small" onClick={() => onReview(keys)} disabled={disabled}><Play size={13} /> Start review</button>
      <button className="icon-button" title="Copy link(s)" aria-label="Copy selected pull request links" onClick={() => onCopyLinks(keys)}><Copy size={15} /></button>
      <button className="icon-button" title="Copy to profile" aria-label="Copy selected pull requests to another profile" onClick={() => onCopyProfile(keys)}><FolderInput size={15} /></button>
      <button className="icon-button" title={localOnlyTitle} aria-label={localOnlyTitle} onClick={() => onDelete(keys)} disabled={activeProfile !== 'local'}><Trash2 size={15} /></button>
      <button className="icon-button" title="Open in browser" aria-label="Open selected pull requests in browser" onClick={() => onOpen(keys)}><ExternalLink size={15} /></button>
      <button className="icon-button batch-clear" aria-label="Clear selected pull requests" onClick={onClear}><X size={16} /></button>
    </div>
  );
}
