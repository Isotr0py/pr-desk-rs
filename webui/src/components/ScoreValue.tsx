import { formatMetric, scoreTone } from '../lib/utils';

export function ScoreValue({ value, label, className = '' }: { value: number | null | undefined; label: string; className?: string }) {
  const missing = value === null || value === undefined || !Number.isFinite(value);
  return (
    <span
      className={`score ${missing ? 'score--missing' : `score--${scoreTone(value)}`} ${className}`}
      title={label}
      aria-label={`${label}: ${missing ? 'not recorded' : formatMetric(value)}`}
    >
      {formatMetric(value)}
    </span>
  );
}
