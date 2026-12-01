import { GitPullRequestArrow } from 'lucide-react';

export function Brand({ compact = false }: { compact?: boolean }) {
  return (
    <div className={`brand ${compact ? 'brand--compact' : ''}`}>
      <span className="brand__mark" aria-hidden="true"><GitPullRequestArrow size={22} /></span>
      {!compact && (
        <span className="brand__wordmark">
          <strong>PR Desk</strong>
          <small>Review workbench</small>
        </span>
      )}
    </div>
  );
}
