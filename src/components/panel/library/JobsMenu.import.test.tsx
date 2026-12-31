// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { JobsMenu } from './JobsMenu';
import { useProcessStore } from '../../../store/useProcessStore';
import { Status } from '../../../types/export';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, unknown>) => (values ? `${key} ${JSON.stringify(values)}` : key),
    i18n: { language: 'en' },
  }),
}));
vi.mock('react-toastify', () => ({ toast: { error: vi.fn(), success: vi.fn() } }));
vi.mock('../../../store/videoIntegration', () => ({
  clearFinishedVideoJobs: vi.fn(),
  isActiveJob: () => false,
  libraryName: (path: string) => path,
  markVideoJobsSeen: vi.fn(),
  useUnseenVideoFailures: () => false,
  useVideoTasks: () => [],
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
beforeEach(() => void vi.useFakeTimers());
afterEach(async () => {
  await act(async () => root.unmount());
  document.body.replaceChildren();
  useProcessStore.setState({ jobs: {} });
  vi.useRealTimers();
});

it('shows speed and time left of an import from its bytes, and still counts the files', async () => {
  const MB = 1024 * 1024;
  const { setImportState } = useProcessStore.getState();
  setImportState({ status: Status.Importing, progress: { current: 0, total: 3 }, bytes: undefined });
  for (let second = 0; second <= 5; second += 1) {
    setImportState({ bytes: { current: second * 10 * MB, total: 200 * MB } });
    // The next file starts right after: the same bytes again must not halve the speed.
    vi.advanceTimersByTime(500);
    setImportState({ progress: { current: 1, total: 3 }, path: '/card/B.ARW' });
    vi.advanceTimersByTime(500);
  }

  const container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(<JobsMenu />));
  await act(async () => container.querySelector<HTMLButtonElement>('button[aria-expanded]')?.click());

  const text = document.body.querySelector('[role="menu"]')?.textContent;
  expect(text).toMatch(/library\.jobs\.rate \{"size":"[^"]*10[^"]*"\}/);
  expect(text).toContain('library.jobs.remaining {"time":"15s"}');
  expect(text).toContain('library.aiJobs.progress {"current":"1","total":"3"}');
});
