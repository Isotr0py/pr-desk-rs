import { Link2 } from 'lucide-react';
import { useState } from 'react';
import type { FormEvent } from 'react';
import { Dialog } from './Dialog';

export function ImportDialog({ busy, onClose, onImport }: { busy: boolean; onClose: () => void; onImport: (url: string) => Promise<boolean> }) {
  const [url, setUrl] = useState('');

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!url.trim() || busy) return;
    if (await onImport(url.trim())) onClose();
  }

  return (
    <Dialog title="Import a pull request" eyebrow="Add to your queue" busy={busy} onClose={onClose} initialFocus="#pr-url">
      <form onSubmit={submit}>
        <label htmlFor="pr-url">GitHub pull request URL</label>
        <div className="input-with-icon"><Link2 size={17} /><input id="pr-url" type="url" required placeholder="https://github.com/owner/repository/pull/123" value={url} onChange={(event) => setUrl(event.target.value)} disabled={busy} /></div>
        <p className="field-help">The server will fetch its metadata and add it to your review queue.</p>
        <div className="modal__actions"><button type="button" className="button" onClick={onClose} disabled={busy}>Cancel</button><button className="button button--primary" type="submit" disabled={busy || !url.trim()}>{busy ? 'Importing…' : 'Import pull request'}</button></div>
      </form>
    </Dialog>
  );
}
