import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { ImportDialog } from './ImportDialog';

describe('ImportDialog', () => {
  it('keeps the URL draft after failure and closes only the dialog on Escape', async () => {
    const user = userEvent.setup();
    const onImport = vi.fn().mockResolvedValue(false);
    const onClose = vi.fn();
    render(<ImportDialog busy={false} onClose={onClose} onImport={onImport} />);
    const input = screen.getByLabelText('GitHub pull request URL');
    const url = 'https://github.com/acme/orbit/pull/42';

    await user.type(input, url);
    await user.click(screen.getByRole('button', { name: 'Import pull request' }));
    expect(onImport).toHaveBeenCalledWith(url);
    expect(input).toHaveValue(url);
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
