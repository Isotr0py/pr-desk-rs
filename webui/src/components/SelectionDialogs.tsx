import { useState } from 'react';
import type { FormEvent } from 'react';
import type { PrRow } from '../types';
import { Dialog } from './Dialog';

export function CopyProfileDialog({ profiles, activeProfile, count, busy, onClose, onCopy }: { profiles: string[]; activeProfile: string; count: number; busy: boolean; onClose: () => void; onCopy: (target: string) => void }) {
  const targets = profiles.filter((profile) => profile !== activeProfile);
  const [target, setTarget] = useState(targets[0] ?? '');

  function submit(event: FormEvent) {
    event.preventDefault();
    if (target && !busy) onCopy(target);
  }

  return (
    <Dialog title="Copy to profile…" eyebrow={`${count} selected`} busy={busy} onClose={onClose} initialFocus="#copy-profile-target">
      {targets.length ? <form onSubmit={submit}><label htmlFor="copy-profile-target">Target profile</label><select id="copy-profile-target" value={target} onChange={(event) => setTarget(event.target.value)} disabled={busy}>{targets.map((profile) => <option key={profile} value={profile}>{profile === 'local' ? 'Local' : profile}</option>)}</select><p className="field-help">The selected pull requests and their existing reviews will be copied. Existing rows in the target are skipped.</p><div className="modal__actions"><button type="button" className="button" onClick={onClose} disabled={busy}>Cancel</button><button type="submit" className="button button--primary" disabled={!target || busy}>{busy ? 'Copying…' : 'Copy pull requests'}</button></div></form> : <><p className="field-help">No other profile is available.</p><div className="modal__actions"><button className="button" onClick={onClose}>Close</button></div></>}
    </Dialog>
  );
}

export function DeletePrsDialog({ rows, busy, onClose, onDelete }: { rows: PrRow[]; busy: boolean; onClose: () => void; onDelete: () => void }) {
  return (
    <Dialog title={`Delete ${rows.length} pull request${rows.length === 1 ? '' : 's'}?`} eyebrow="Local profile only" busy={busy} onClose={onClose}>
      <p className="field-help">This removes the selected pull requests, reviews, and cached diffs from the local profile. This action cannot be undone.</p>
      <div className="delete-preview">{rows.slice(0, 5).map((row) => <code key={`${row.repo}#${row.number}`}>#{row.number} {row.title}</code>)}{rows.length > 5 && <span>and {rows.length - 5} more…</span>}</div>
      <div className="modal__actions"><button className="button" onClick={onClose} disabled={busy}>Cancel</button><button className="button button--danger" onClick={onDelete} disabled={busy}>{busy ? 'Deleting…' : 'Delete permanently'}</button></div>
    </Dialog>
  );
}
