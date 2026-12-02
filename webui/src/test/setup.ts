import '@testing-library/jest-dom/vitest';
import { afterEach } from 'vitest';

class TestResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}

vi.stubGlobal('ResizeObserver', TestResizeObserver);

afterEach(() => {
  vi.useRealTimers();
});
