import '@testing-library/jest-dom/vitest';
import { cleanup } from '@testing-library/react';
import { afterEach } from 'vitest';

class TestResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}

class TestWebSocket {
  static readonly OPEN = 1;
  static readonly CLOSED = 3;
  readonly url: string;
  readyState = 0;
  binaryType = 'blob';
  onopen: ((event: Event) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;

  constructor(url: string) {
    this.url = url;
  }

  send() {}
  close() {
    this.readyState = TestWebSocket.CLOSED;
  }
}

vi.stubGlobal('ResizeObserver', TestResizeObserver);
vi.stubGlobal('WebSocket', TestWebSocket);

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});
