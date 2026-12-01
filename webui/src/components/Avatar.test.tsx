import { fireEvent, render, screen } from '@testing-library/react';
import { Avatar } from './Avatar';

describe('Avatar', () => {
  it('loads a lazily loaded GitHub avatar with user and medium defaults', () => {
    render(<Avatar name="octocat" />);

    const avatar = screen.getByRole('img', { name: 'octocat' });
    expect(avatar).toHaveAttribute('src', 'https://github.com/octocat.png?size=128');
    expect(avatar).toHaveAttribute('loading', 'lazy');
    expect(avatar).toHaveClass('avatar', 'avatar--user', 'avatar--md');
  });

  it('uses the supplied source and semantic organization classes', () => {
    render(<Avatar name="Acme" kind="org" size="lg" src="/acme.png" className="custom-avatar" />);

    const avatar = screen.getByRole('img', { name: 'Acme' });
    expect(avatar).toHaveAttribute('src', '/acme.png');
    expect(avatar).toHaveClass('avatar--org', 'avatar--lg', 'custom-avatar');
  });

  it('safely encodes names, including malformed Unicode', () => {
    const { rerender } = render(<Avatar name="acme/web ui" />);
    expect(screen.getByRole('img')).toHaveAttribute('src', 'https://github.com/acme%2Fweb%20ui.png?size=128');

    expect(() => rerender(<Avatar name={'bad\uD800name'} />)).not.toThrow();
    expect(screen.getByRole('img')).toHaveAttribute('src', 'https://github.com/bad%EF%BF%BDname.png?size=128');
  });

  it('falls back to an initial and recovers when the source changes', () => {
    const { rerender } = render(<Avatar name="alice" src="/missing.png" size="sm" />);
    fireEvent.error(screen.getByRole('img', { name: 'alice' }));

    const fallback = screen.getByRole('img', { name: 'alice' });
    expect(fallback).toHaveTextContent('A');
    expect(fallback).toHaveClass('avatar', 'avatar--user', 'avatar--sm');

    rerender(<Avatar name="alice" src="/available.png" size="sm" />);
    expect(screen.getByRole('img', { name: 'alice' })).toHaveAttribute('src', '/available.png');
  });
});
