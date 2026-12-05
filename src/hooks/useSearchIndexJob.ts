import { useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Invokes } from '../types/invokes';
import { JobKind, JobStatus, useProcessStore } from '../store/useProcessStore';
import { useEditorStore } from '../store/useEditorStore';

interface SearchIndexProgress {
  current: number;
  total: number;
  folder: string;
}

/** Tracks the one-off search-index backfill as its own job, so it never disables the search
 * box. The backfill waits while the editor is open. */
export function useSearchIndexJob() {
  useEffect(() => {
    let active = true;
    let jobId: string | null = null;

    const listeners = [
      listen<SearchIndexProgress>('search-index-started', ({ payload }) => {
        if (!active) return;
        const { removeJob, startJob } = useProcessStore.getState();
        if (jobId) removeJob(jobId);
        jobId = startJob(JobKind.SearchIndex, {
          status: editorOpen ? JobStatus.Paused : JobStatus.Running,
          progress: { current: payload.current, total: payload.total },
          detail: payload.folder,
        });
      }),
      listen<SearchIndexProgress>('search-index-progress', ({ payload }) => {
        if (active && jobId)
          useProcessStore.getState().updateJob(jobId, { progress: { current: payload.current, total: payload.total } });
      }),
      listen('search-index-finished', () => {
        if (active && jobId) useProcessStore.getState().updateJob(jobId, { status: JobStatus.Success });
        jobId = null;
      }),
      listen<{ user: boolean }>('search-index-cancelled', ({ payload }) => {
        if (!active || !jobId) return;
        const { removeJob, updateJob } = useProcessStore.getState();
        // Leaving the folder stops the backfill quietly; it resumes the next time the folder opens.
        if (payload?.user) updateJob(jobId, { status: JobStatus.Cancelled });
        else removeJob(jobId);
        jobId = null;
      }),
    ];

    let editorOpen = !!useEditorStore.getState().selectedImage;
    const syncPause = () => {
      const { jobs, updateJob } = useProcessStore.getState();
      // A job that is already cancelling stays so until the backend confirms it.
      if (jobId && (jobs[jobId]?.status === JobStatus.Running || jobs[jobId]?.status === JobStatus.Paused))
        updateJob(jobId, { status: editorOpen ? JobStatus.Paused : JobStatus.Running });
      invoke(Invokes.SetSearchIndexPaused, { paused: editorOpen }).catch((err) =>
        console.error('Failed to pause the search index:', err),
      );
    };
    void syncPause();
    const unsubscribe = useEditorStore.subscribe((state) => {
      const open = !!state.selectedImage;
      if (open !== editorOpen) {
        editorOpen = open;
        void syncPause();
      }
    });

    return () => {
      active = false;
      unsubscribe();
      listeners.forEach((p) => p.then((unlisten) => unlisten()));
    };
  }, []);
}

export function cancelSearchIndex(jobId: string) {
  useProcessStore.getState().updateJob(jobId, { status: JobStatus.Cancelling });
  return invoke(Invokes.CancelSearchIndex);
}
