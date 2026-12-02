import { useState } from 'react';
import { avatarResourcePath } from '../lib/api';

type AvatarProps = {
  name: string;
  kind?: 'user' | 'org';
  size?: 'sm' | 'md' | 'lg';
  src?: string;
  className?: string;
};

export function Avatar({ name, kind = 'user', size = 'md', src, className }: AvatarProps) {
  const avatarSrc = src ?? (name ? avatarResourcePath(kind, name) : '');
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const classes = `avatar avatar--${kind} avatar--${size}${className ? ` ${className}` : ''}`;

  if (!avatarSrc || failedSrc === avatarSrc) {
    const initial = Array.from(name.trim())[0]?.toUpperCase() || '?';
    return <span className={classes} role="img" aria-label={name || 'Avatar'}>{initial}</span>;
  }

  return (
    <img
      className={classes}
      src={avatarSrc}
      alt={name}
      loading="lazy"
      onError={() => setFailedSrc(avatarSrc)}
    />
  );
}
