import { useState } from 'react';

type AvatarProps = {
  name: string;
  kind?: 'user' | 'org';
  size?: 'sm' | 'md' | 'lg';
  src?: string;
  className?: string;
};

function githubAvatarUrl(name: string) {
  const encodedName = Array.from(name, (character) => {
    try {
      return encodeURIComponent(character);
    } catch {
      return encodeURIComponent('\uFFFD');
    }
  }).join('');
  return `https://github.com/${encodedName}.png?size=128`;
}

export function Avatar({ name, kind = 'user', size = 'md', src, className }: AvatarProps) {
  const avatarSrc = src ?? githubAvatarUrl(name);
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const classes = `avatar avatar--${kind} avatar--${size}${className ? ` ${className}` : ''}`;

  if (failedSrc === avatarSrc) {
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
