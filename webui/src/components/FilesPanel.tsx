import { ChevronDown, FileCode2, Files, RefreshCw } from 'lucide-react';
import { useEffect, useState } from 'react';
import type { PrDetail, WorkbenchViewState } from '../types';
import { prId } from '../lib/utils';
import { DiffViewer } from './DiffViewer';
import { AsyncSection } from './AsyncSection';

export function FilesPanel({ detail, onRefresh, state }: { detail: PrDetail; onRefresh?: () => void; state?: WorkbenchViewState }) {
  const [expanded, setExpanded] = useState<Set<number>>(new Set());
  const identity = `${prId(detail)}:${detail.head_sha}`;
  useEffect(() => setExpanded(new Set()), [identity]);

  function toggle(index: number) {
    setExpanded((current) => {
      const next = new Set(current);
      if (next.has(index)) next.delete(index);
      else next.add(index);
      return next;
    });
  }

  if (state?.load === 'error' && state.content === 'empty' && !detail.files.length) {
    return <section className="detail-section files-section"><div className="section-heading"><h3>Changed files</h3><span>0 files</span></div><AsyncSection state={state} emptyTitle="No changed files" emptyHint="File information is not available for this pull request." onRetry={onRefresh} /></section>;
  }

  return (
    <section className="detail-section files-section">
      <div className="section-heading"><h3>Changed files</h3><span>{detail.files.length} files</span></div>
      {detail.files.length ? <div className="files-list">{detail.files.map((file, index) => {
        const isExpanded = expanded.has(index);
        return <div className="file-item" key={`${file.path}-${index}`}><button className={`file-row ${isExpanded ? 'is-active' : ''}`} onClick={() => toggle(index)} disabled={!detail.has_diff} aria-expanded={isExpanded}><FileCode2 size={15} /><span>{file.path}</span><small className="diff-add">+{file.adds}</small><small className="diff-del">−{file.dels}</small><ChevronDown className={isExpanded ? 'is-expanded' : ''} size={14} /></button>{isExpanded && <DiffViewer key={`${identity}:${index}`} pr={detail} headSha={detail.head_sha} file={file} fileIndex={index} />}</div>;
      })}</div> : <div className="empty-state empty-state--tab"><Files size={28} /><h3>No changed files</h3><p>File information is not available for this pull request.</p></div>}
      {!detail.has_diff && <div className="partial-notice"><p className="field-help">Diff content is not available yet. The file list may be partial.</p>{onRefresh && <button className="text-button" onClick={onRefresh}><RefreshCw size={13} /> Refresh pull request</button>}</div>}
    </section>
  );
}
