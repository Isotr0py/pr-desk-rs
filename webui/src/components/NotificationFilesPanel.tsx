import { ChevronDown, FileCode2, Files } from 'lucide-react';
import { useState } from 'react';
import type { NotificationDiffFile, PrFile, WorkbenchViewState } from '../types';
import { DiffLines } from './DiffLines';
import { AsyncSection, StateNotices } from './AsyncSection';

export function NotificationFilesPanel({ files, diff, filesState, diffState, onRetry }: { files: PrFile[]; diff: NotificationDiffFile[]; filesState: WorkbenchViewState; diffState: WorkbenchViewState; onRetry: () => void }) {
  const [expanded, setExpanded] = useState<Set<number>>(new Set());
  const count = diff.length || files.length;

  function toggle(index: number) {
    setExpanded((current) => {
      const next = new Set(current);
      if (next.has(index)) next.delete(index);
      else next.add(index);
      return next;
    });
  }

  return (
    <section className="detail-section files-section">
      <div className="section-heading"><h3>Changed files</h3><span>{count} files</span></div>
      {!count && (filesState.load === 'error' || diffState.load === 'error') && <AsyncSection state={filesState.load === 'error' ? filesState : diffState} emptyTitle="No changed files" emptyHint="File information is not available for this notification." onRetry={onRetry} />}
      {count > 0 && <StateNotices state={diff.length ? diffState : filesState} onRetry={onRetry} />}
      {count > 0 && filesState.load === 'error' && <div className="inline-error" role="alert">{filesState.error?.message}</div>}
      {count > 0 && diffState.load === 'error' && <div className="inline-error" role="alert">{diffState.error?.message}</div>}
      {diff.length ? <div className="files-list">{diff.map((file, index) => {
        const isExpanded = expanded.has(index);
        const adds = file.lines.filter((line) => line.kind === 'add').length;
        const dels = file.lines.filter((line) => line.kind === 'del').length;
        return <div className="file-item" key={`${file.path}-${index}`}><button className={`file-row ${isExpanded ? 'is-active' : ''}`} onClick={() => toggle(index)} aria-expanded={isExpanded}><FileCode2 size={15} /><span>{file.path}</span><small className="diff-add">+{adds}</small><small className="diff-del">−{dels}</small><ChevronDown className={isExpanded ? 'is-expanded' : ''} size={14} /></button>{isExpanded && <DiffLines lines={file.lines} />}</div>;
      })}</div> : files.length ? <div className="files-list">{files.map((file, index) => <div className="file-row" key={`${file.path}-${index}`}><FileCode2 size={15} /><span>{file.path}</span><small className="diff-add">+{file.adds}</small><small className="diff-del">−{file.dels}</small></div>)}</div> : filesState.load === 'error' ? null : <div className="empty-state empty-state--tab"><Files size={28} /><h3>No changed files</h3><p>File information is not available for this notification.</p></div>}
    </section>
  );
}
