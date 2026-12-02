import type { ViewContentState, WorkbenchViewState } from '../types';

export function readyView(hasContent: boolean, partial = false): WorkbenchViewState {
  return {
    load: 'ready',
    content: hasContent ? partial ? 'partial' : 'complete' : 'empty',
    pending: false,
    stale: false,
  };
}

export function loadingView(hasContent: boolean, partial = hasContent): WorkbenchViewState {
  return {
    load: 'loading',
    content: hasContent ? partial ? 'partial' : 'complete' : 'empty',
    pending: true,
    stale: hasContent,
  };
}

export function failedView(code: string, message: string, hasContent: boolean, partial = hasContent): WorkbenchViewState {
  return {
    load: 'error',
    content: hasContent ? partial ? 'partial' : 'complete' : 'empty',
    pending: false,
    stale: hasContent,
    error: { code, message },
  };
}

export function withViewContent(state: WorkbenchViewState, content: ViewContentState): WorkbenchViewState {
  return { ...state, content };
}
