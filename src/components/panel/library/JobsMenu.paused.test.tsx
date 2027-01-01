// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { JobsMenu } from './JobsMenu';
import { JobKind, JobStatus, useProcessStore } from '../../../store/useProcessStore';
import { useLibraryStore } from '../../../store/useLibraryStore';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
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

let root: Root | undefined;
let container: HTMLDivElement | undefined;

afterEach(async () => {
  await act(async () => root?.unmount());
  container?.remove();
  root = undefined;
  container = undefined;
  useProcessStore.setState({ jobs: {} });
  useLibraryStore.setState({ imageList: [] });
});

it('lists a paused search index as paused without a spinner', async () => {
  useProcessStore.getState().startJob(JobKind.SearchIndex, {
    status: JobStatus.Paused,
    progress: { current: 3, total: 10 },
    detail: '/photos/trip',
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root?.render(<JobsMenu />));
  const toggle = container.querySelector<HTMLButtonElement>('button[aria-expanded]');
  await act(async () => toggle?.click());

  const menu = document.body.querySelector('[role="menu"]');
  expect(menu?.textContent).toContain('library.aiJobs.pausedItem');
  expect(menu?.textContent).toContain('library.jobs.kinds.searchIndex');
  expect(menu?.querySelector('.animate-spin')).toBeNull();
  expect(useProcessStore.getState().jobs[Object.keys(useProcessStore.getState().jobs)[0]].finishedAt).toBeNull();
});

it('names the size of a model download before the model, so that a narrow row keeps it', async () => {
  useProcessStore.getState().startJob(JobKind.ModelDownload, {
    progress: { current: 1000, total: 204_632_164 },
    detail: 'Inpainting Model',
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root?.render(<JobsMenu />));
  await act(async () => container?.querySelector<HTMLButtonElement>('button[aria-expanded]')?.click());

  expect(document.body.querySelector('[role="menu"]')?.textContent).toContain(
    'library.jobs.modelDownloadOnce · Inpainting Model',
  );
});
