import { useEffect, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useLibraryStore } from '../store/useLibraryStore';
import { useFocusScoreStore } from '../store/useFocusScoreStore';
import { Invokes } from '../types/invokes';
import type { ImageFile } from '../types/library';
import { type FocusScore, type FocusScores, sharpnessFilterActive } from '../utils/focusScores';

const FOCUS_SCORES_EVENT = 'focus-scores';

const scorable = (image: ImageFile) => !image.is_video && !image.is_video_project && !image.is_cloud_placeholder;

function requestScores(paths: string[], front = false) {
  return invoke<FocusScores>(Invokes.RequestFocusScores, { paths, front })
    .then((scores) => useFocusScoreStore.getState().merge(scores))
    .catch((error) => console.warn('Could not read focus scores:', error));
}

/** Listens for scores as the background scorer measures them. Mount once. */
export function useFocusScoreEvents() {
  useEffect(() => {
    const unlisten = listen<FocusScores>(FOCUS_SCORES_EVENT, (event) =>
      useFocusScoreStore.getState().merge(event.payload),
    );
    // A photo whose file changed since it was scored (a reused name, a file replaced in place) is scored again.
    const unsubscribe = useLibraryStore.subscribe((state, previous) => {
      if (state.imageList !== previous.imageList) useFocusScoreStore.getState().dropStale(state.imageList);
    });
    return () => {
      unlisten.then((stop) => stop());
      unsubscribe();
    };
  }, []);
}

/** Scores the shown folder while the library is sorted or filtered by sharpness. */
export function useLibraryFocusScores() {
  const needed = useLibraryStore(
    (state) => state.sortCriteria.key === 'sharpness' || sharpnessFilterActive(state.filterCriteria),
  );
  const imageList = useLibraryStore((state) => state.imageList);
  // The key includes `modified`, so a list with the same names but changed files asks again.
  const { pathsKey, paths } = useMemo(() => {
    const scored = needed ? imageList.filter(scorable) : [];
    return {
      pathsKey: scored.map((image) => `${image.modified}\t${image.path}`).join('\n'),
      paths: scored.map((image) => image.path),
    };
  }, [needed, imageList]);
  const pathsRef = useRef(paths);
  pathsRef.current = paths;
  const requested = useRef(false);

  useEffect(() => {
    if (!needed) {
      if (requested.current) requestScores([]);
      requested.current = false;
      return;
    }
    requested.current = true;
    requestScores(pathsRef.current);
  }, [needed, pathsKey]);
}

/** One photo's score, measured ahead of the folder queue. undefined while it is measured. */
export function useFocusScore(path: string | null | undefined): FocusScore | null | undefined {
  const canScore = useLibraryStore((state) => {
    const image = path ? state.imageList.find((item) => item.path === path) : undefined;
    return !image || scorable(image);
  });
  const score = useFocusScoreStore((state) => (path ? state.scores[path] : undefined));

  useEffect(() => {
    if (path && canScore && score === undefined) requestScores([path], true);
  }, [path, canScore, score]);

  if (path && !canScore) return null;
  return score;
}
