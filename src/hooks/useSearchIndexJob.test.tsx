// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';

const handlers: Record<string, (event: { payload: unknown }) => void> = {};
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn((name: string, handler: (event: { payload: unknown }) => void) => {
    handlers[name] = handler;
    return Promise.resolve(() => delete handlers[name]);
  }),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(() => Promise.resolve()) }));

import { invoke } from '@tauri-apps/api/core';
import { cancelSearchIndex, useSearchIndexJob } from './useSearchIndexJob';
import { JobKind, JobStatus, selectAiTaggingJob, useProcessStore } from '../store/useProcessStore';
import { useEditorStore } from '../store/useEditorStore';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function mount() {
  const root = createRoot(document.createElement('div'));
  act(() => root.render(createElement(() => (useSearchIndexJob(), null))));
  return root;
}

const searchJobs = () => Object.values(useProcessStore.getState().jobs).filter((j) => j.kind === JobKind.SearchIndex);
const emit = (name: string, payload: unknown = null) => act(() => handlers[name]({ payload }));

afterEach(() => {
  useProcessStore.setState({ jobs: {} });
  useEditorStore.setState({ selectedImage: null });
  vi.mocked(invoke).mockClear();
});

it('shows the backfill as its own job, never as AI tagging, and finishes it', () => {
  const root = mount();
  emit('search-index-started', { current: 0, total: 40, folder: '/photos/trip' });
  emit('search-index-progress', { current: 12, total: 40, folder: '/photos/trip' });
  expect(searchJobs()).toHaveLength(1);
  expect(searchJobs()[0]).toMatchObject({ progress: { current: 12, total: 40 }, detail: '/photos/trip' });
  // The search box is disabled only by the AI tagging job.
  expect(selectAiTaggingJob(useProcessStore.getState())).toBeNull();
  emit('search-index-finished');
  expect(searchJobs()[0].status).toBe(JobStatus.Success);
  act(() => root.unmount());
});

it('keeps a cancelled job when the user stopped it and drops it when the folder changed', async () => {
  const root = mount();
  emit('search-index-started', { current: 0, total: 5, folder: '/a' });
  await cancelSearchIndex(searchJobs()[0].id);
  expect(invoke).toHaveBeenCalledWith('cancel_search_index');
  emit('search-index-cancelled', { user: true });
  expect(searchJobs()[0].status).toBe(JobStatus.Cancelled);

  useProcessStore.setState({ jobs: {} });
  emit('search-index-started', { current: 0, total: 5, folder: '/b' });
  emit('search-index-cancelled', { user: false });
  expect(searchJobs()).toHaveLength(0);
  act(() => root.unmount());
});

it('pauses the backfill while the editor is open and shows the paused state', () => {
  const root = mount();
  emit('search-index-started', { current: 0, total: 5, folder: '/a' });
  expect(invoke).toHaveBeenLastCalledWith('set_search_index_paused', { paused: false });
  act(() => useEditorStore.setState({ selectedImage: { path: '/a.ARW' } as never }));
  expect(invoke).toHaveBeenLastCalledWith('set_search_index_paused', { paused: true });
  expect(searchJobs()[0]).toMatchObject({ status: JobStatus.Paused, finishedAt: null });
  act(() => useEditorStore.setState({ selectedImage: null }));
  expect(invoke).toHaveBeenLastCalledWith('set_search_index_paused', { paused: false });
  expect(searchJobs()[0]).toMatchObject({ status: JobStatus.Running, finishedAt: null });
  act(() => root.unmount());
});

it('keeps a cancelling job cancelling when the editor opens or closes', async () => {
  const root = mount();
  emit('search-index-started', { current: 0, total: 5, folder: '/a' });
  await cancelSearchIndex(searchJobs()[0].id);
  act(() => useEditorStore.setState({ selectedImage: { path: '/a.ARW' } as never }));
  act(() => useEditorStore.setState({ selectedImage: null }));
  expect(searchJobs()[0].status).toBe(JobStatus.Cancelling);
  act(() => root.unmount());
});
