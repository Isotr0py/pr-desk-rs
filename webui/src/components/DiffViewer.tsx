import { ChevronLeft, ChevronRight, FileCode2, RefreshCw } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { DiffChunk, PrFile, PrKey } from '../types';
import { api } from '../lib/api';
import { DiffLines } from './DiffLines';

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
  const [retry, setRetry] = useState(0);
  const requestRef = useRef(0);
  const limit = 500;
  const repo = pr.repo;
  const number = pr.number;

  useEffect(() => {
    const request = ++requestRef.current;
    let active = true;
    setLoading(true);
    setError(null);
    api.diff({ repo, number }, fileIndex, offset, limit).then((result) => {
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
  }, [file.path, fileIndex, headSha, number, offset, repo, retry]);

  const range = chunk && chunk.lines.length ? `${chunk.offset + 1}–${Math.min(chunk.offset + chunk.lines.length, chunk.total)} of ${chunk.total}` : chunk ? `0 of ${chunk.total}` : loading ? 'Loading diff' : 'Diff unavailable';
  return (
    <section className="diff-viewer" aria-label={`Diff for ${file.path}`}>
      <div className="diff-viewer__header"><div><FileCode2 size={15} /><strong>{file.path}</strong><span className="diff-add">+{file.adds}</span><span className="diff-del">−{file.dels}</span></div><span>{range}</span></div>
      {error && <div className="inline-error" role="alert"><span>{error}</span><button className="text-button" onClick={() => setRetry((value) => value + 1)}><RefreshCw size={13} /> Try again</button></div>}
      {loading && !chunk ? <div className="diff-loading"><RefreshCw className="spin" size={18} /> Loading diff…</div> : chunk ? <DiffLines lines={chunk.lines} loading={loading} /> : !error && <div className="diff-loading">No diff lines are available for this file.</div>}
      {chunk && chunk.total > chunk.lines.length && <div className="diff-pagination"><button className="button button--small" disabled={offset === 0 || loading} onClick={() => setOffset(Math.max(0, offset - limit))}><ChevronLeft size={14} /> Previous</button><span>500 lines per page</span><button className="button button--small" disabled={offset + chunk.lines.length >= chunk.total || loading} onClick={() => setOffset(offset + limit)}>Next <ChevronRight size={14} /></button></div>}
    </section>
  );
}
