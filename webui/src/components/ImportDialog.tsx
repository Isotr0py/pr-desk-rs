import { Link2, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';

export function ImportDialog({ busy, onClose, onImport }: { busy: boolean; onClose: () => void; onImport: (url: string) => Promise<boolean> }) {
  const [url, setUrl] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    inputRef.current?.focus();
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !busy) onClose();
    };
    window.addEventListener('keydown', closeOnEscape);
    return () => window.removeEventListener('keydown', closeOnEscape);
  }, [busy, onClose]);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!url.trim()) return;
    if (await onImport(url.trim())) onClose();
  }

  return (
    <div className="modal-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget && !busy) onClose();
    }}>
      <section className="modal" role="dialog" aria-modal="true" aria-labelledby="import-title">
        <div className="modal__header"><div><span className="eyebrow">Add to your queue</span><h2 id="import-title">Import a pull request</h2></div><button className="icon-button" aria-label="Close import dialog" onClick={onClose} disabled={busy}><X size={18} /></button></div>
        <form onSubmit={submit}>
          <label htmlFor="pr-url">GitHub pull request URL</label>
          <div className="input-with-icon"><Link2 size={17} /><input ref={inputRef} id="pr-url" type="url" required placeholder="https://github.com/owner/repository/pull/123" value={url} onChange={(event) => setUrl(event.target.value)} disabled={busy} /></div>
          <p className="field-help">The server will fetch its metadata and add it to your review queue.</p>
          <div className="modal__actions"><button type="button" className="button" onClick={onClose} disabled={busy}>Cancel</button><button className="button button--primary" type="submit" disabled={busy || !url.trim()}>{busy ? 'Importing…' : 'Import pull request'}</button></div>
        </form>
      </section>
    </div>
  );
}
