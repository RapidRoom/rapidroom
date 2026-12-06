// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import AppErrorBoundary from './AppErrorBoundary';
import { useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';

const mocks = vi.hoisted(() => ({ flush: vi.fn(), flushHistory: vi.fn(), invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string, o?: { defaultValue?: string }) => o?.defaultValue ?? key }),
}));
vi.mock('../../hooks/useEditorActions', () => ({
  flushEditorDraft: mocks.flush,
  debouncedSetHistory: { flush: mocks.flushHistory },
}));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let shouldThrow = true;
const Bomb = () => {
  if (shouldThrow) throw new Error('boom');
  return <span data-testid="recovered" />;
};

let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  shouldThrow = true;
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.spyOn(console, 'error').mockImplementation(() => {});
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  mocks.flush.mockClear();
  mocks.flushHistory.mockClear();
});

it('shows a recovery card, isolates the failing view and restores without touching edits or history', async () => {
  const adjustments = { exposure: 1.5 };
  const history = [{ exposure: 0 }, adjustments];
  useEditorStore.setState({ adjustments, history, historyIndex: 1 } as never);
  useUIStore.setState({ activeView: 'editor' } as never);
  const sidecarWrites = mocks.invoke.mock.calls.length;

  await act(async () =>
    root.render(
      <>
        <AppErrorBoundary scope="editor">
          <Bomb />
        </AppErrorBoundary>
        <AppErrorBoundary scope="library">
          <span data-testid="library" />
        </AppErrorBoundary>
      </>,
    ),
  );

  const card = host.querySelector('[data-error-boundary="editor"]');
  expect(card?.textContent).toContain('boom');
  expect(host.querySelector('[data-testid=library]')).not.toBeNull();
  expect(console.error).toHaveBeenCalledWith(expect.stringContaining('[ErrorBoundary:editor] boom'));

  shouldThrow = false;
  await act(async () => host.querySelector('button')!.click());

  expect(host.querySelector('[data-testid=recovered]')).not.toBeNull();
  expect(host.querySelector('[role=alert]')).toBeNull();
  expect(mocks.flush).toHaveBeenCalledTimes(1);
  expect(mocks.flushHistory).toHaveBeenCalledTimes(1);
  expect(useUIStore.getState().activeView).toBe('library');
  const state = useEditorStore.getState();
  expect(state.adjustments).toBe(adjustments);
  expect(state.history).toBe(history);
  expect(state.historyIndex).toBe(1);
  expect(mocks.invoke.mock.calls.length).toBe(sidecarWrites);
});

it('resets the editor boundary when the photo changes and survives non-Error throws', async () => {
  const Thrower = ({ value }: { value: unknown }) => {
    if (value !== 'ok') throw value;
    return <span data-testid="healthy" />;
  };
  const render = (scope: 'editor' | 'app', path: string, value: unknown) =>
    act(async () =>
      root.render(
        <AppErrorBoundary scope={scope} resetKey={path}>
          <Thrower value={value} />
        </AppErrorBoundary>,
      ),
    );

  await render('editor', '/a.jpg', 'bad');
  expect(host.querySelector('[data-error-boundary="editor"]')?.textContent).toContain('bad');
  await render('editor', '/b.jpg', 'ok');
  expect(host.querySelector('[data-testid=healthy]')).not.toBeNull();
  expect(host.querySelector('[role=alert]')).toBeNull();

  for (const value of [null, undefined, { code: 7 }]) {
    await render('app', `/${String(value)}`, value);
    expect(host.querySelector('[data-error-boundary="app"]')).not.toBeNull();
  }
  expect(console.error).toHaveBeenCalledWith(expect.stringContaining('[ErrorBoundary:app] null'));
});
