import type { DiffLine } from '../types';

export function DiffLines({ lines, loading = false }: { lines: DiffLine[]; loading?: boolean }) {
  return (
    <div className={`diff-code ${loading ? 'is-loading' : ''}`} role="table" aria-label="Source diff">
      {lines.map((line, index) => (
        <div className={`diff-line diff-line--${line.kind}`} role="row" key={`${index}-${line.kind}`}>
          <span className="diff-line__number" role="cell" aria-label={line.number ? `Line ${line.number}` : undefined}>{line.number ? line.number : ''}</span>
          <pre role="cell">{line.text}</pre>
        </div>
      ))}
    </div>
  );
}
