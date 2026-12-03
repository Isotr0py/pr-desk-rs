import { ChevronLeft, ChevronRight, FileCode2, RefreshCw } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { DiffChunk, PrFile, PrKey } from '../types';
import { api } from '../lib/api';

interface DiffViewerProps {
  pr: PrKey;
  headSha: string;
  file: PrFile;
  fileIndex: number;
}

export function DiffViewer({ pr, headSha, file, fileIndex }: DiffViewerProps) {
  const [offset, setOffset] = useState(0);
  const [chunk, setChunk] = useState<DiffChunk | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const requestRef = useRef(0);
  const limit = 500;

  useEffect(() => {
    const request = ++requestRef.current;
    let active = true;
    setLoading(true);
    setError(null);
    api.diff(pr, fileIndex, offset, limit).then((result) => {
      if (!active || request !== requestRef.current) return;
      if (headSha && result.head_sha && result.head_sha !== headSha) {
        setChunk(null);
        setError('This diff belongs to a different head commit. Refresh the pull request and try again.');
        return;
      }
      if (result.path !== file.path) {
        setChunk(null);
        setError('The file list changed while loading this diff. Refresh the pull request to reconcile it.');
        return;
      }
      setChunk(result);
    }).catch((reason: unknown) => {
      if (active && request === requestRef.current) setError(reason instanceof Error ? reason.message : 'Unable to load the diff.');
    }).finally(() => {
      if (active && request === requestRef.current) setLoading(false);
    });
    return () => {
      active = false;
    };
  }, [file.path, fileIndex, headSha, offset, pr]);

  return (
    <section className="diff-viewer" aria-label={`Diff for ${file.path}`}>
      <div className="diff-viewer__header"><div><FileCode2 size={15} /><strong>{file.path}</strong><span className="diff-add">+{file.adds}</span><span className="diff-del">−{file.dels}</span></div><span>{chunk ? `${chunk.offset + 1}–${Math.min(chunk.offset + chunk.lines.length, chunk.total)} of ${chunk.total}` : 'Loading diff'}</span></div>
      {error ? <div className="inline-error" role="alert">{error}</div> : loading && !chunk ? <div className="diff-loading"><RefreshCw className="spin" size={18} /> Loading diff…</div> : chunk && <div className={`diff-code ${loading ? 'is-loading' : ''}`} role="table" aria-label="Source diff">{chunk.lines.map((line, index) => <div className={`diff-line diff-line--${line.kind}`} role="row" key={`${chunk.offset + index}-${line.kind}`}><span className="diff-line__number">{line.number ? line.number : ''}</span><span className="diff-line__sign">{line.kind === 'add' ? '+' : line.kind === 'del' ? '−' : line.kind === 'hunk' ? '···' : ' '}</span><pre>{line.text}</pre></div>)}</div>}
      {chunk && chunk.total > chunk.lines.length && <div className="diff-pagination"><button className="button button--small" disabled={offset === 0 || loading} onClick={() => setOffset(Math.max(0, offset - limit))}><ChevronLeft size={14} /> Previous</button><span>500 lines per page</span><button className="button button--small" disabled={offset + chunk.lines.length >= chunk.total || loading} onClick={() => setOffset(offset + limit)}>Next <ChevronRight size={14} /></button></div>}
    </section>
  );
}
