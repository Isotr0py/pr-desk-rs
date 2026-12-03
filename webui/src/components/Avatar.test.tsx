import { fireEvent, render, screen } from '@testing-library/react';
import { Avatar } from './Avatar';

describe('Avatar', () => {
  it('safely encodes names, including malformed Unicode', () => {
    const { rerender } = render(<Avatar name="acme/web ui" />);
    expect(screen.getByRole('img')).toHaveAttribute('src', 'https://github.com/acme%2Fweb%20ui.png?size=128');

    expect(() => rerender(<Avatar name={'bad\uD800name'} />)).not.toThrow();
    expect(screen.getByRole('img')).toHaveAttribute('src', 'https://github.com/bad%EF%BF%BDname.png?size=128');
  });

  it('falls back to an initial and recovers when the name changes', () => {
    const { rerender } = render(<Avatar name="alice" size="sm" />);
    fireEvent.error(screen.getByRole('img', { name: 'alice' }));

    expect(screen.getByRole('img', { name: 'alice' })).toHaveTextContent('A');

    rerender(<Avatar name="bob" size="sm" />);
    expect(screen.getByRole('img', { name: 'bob' })).toHaveAttribute('src', 'https://github.com/bob.png?size=128');
  });
});
