import { fireEvent, render, screen } from '@testing-library/react';
import { Avatar } from './Avatar';

describe('Avatar', () => {
  it('safely encodes names, including malformed Unicode', () => {
    const { rerender } = render(<Avatar name="acme/web ui" />);
    expect(screen.getByRole('img')).toHaveAttribute('src', '/api/v1/avatars/user/acme%2Fweb%20ui');

    expect(() => rerender(<Avatar name={'bad\uD800name'} />)).not.toThrow();
    expect(screen.getByRole('img')).toHaveAttribute('src', '/api/v1/avatars/user/bad%EF%BF%BDname');
  });

  it('falls back to an initial and recovers when the name changes', () => {
    const { rerender } = render(<Avatar name="alice" size="sm" />);
    fireEvent.error(screen.getByRole('img', { name: 'alice' }));

    expect(screen.getByRole('img', { name: 'alice' })).toHaveTextContent('A');

    rerender(<Avatar name="bob" size="sm" />);
    expect(screen.getByRole('img', { name: 'bob' })).toHaveAttribute('src', '/api/v1/avatars/user/bob');
  });
});
