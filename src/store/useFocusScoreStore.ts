import { create } from 'zustand';
import { useLibraryStore } from './useLibraryStore';
import type { ImageFile } from '../types/library';
import type { FocusScores } from '../utils/focusScores';

interface FocusScoreState {
  scores: FocusScores;
  /** The listing's `modified` for each scored path when its score arrived. */
  modified: Record<string, number>;
  merge: (scores: FocusScores) => void;
  /** Forgets scores of photos whose `modified` changed, so they are asked for again. */
  dropStale: (imageList: ImageFile[]) => void;
}

export const useFocusScoreStore = create<FocusScoreState>((set) => ({
  scores: {},
  modified: {},
  merge: (scores) => {
    const paths = Object.keys(scores);
    if (paths.length === 0) return;
    const listed = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image.modified]));
    set((state) => {
      const modified = { ...state.modified };
      for (const path of paths) {
        const time = listed.get(path);
        if (time === undefined) delete modified[path];
        else modified[path] = time;
      }
      return { scores: { ...state.scores, ...scores }, modified };
    });
  },
  dropStale: (imageList) => {
    const { scores, modified } = useFocusScoreStore.getState();
    const stale = imageList.filter((image) => image.path in scores && modified[image.path] !== image.modified);
    if (stale.length === 0) return;
    const keptScores = { ...scores };
    const keptModified = { ...modified };
    for (const image of stale) {
      delete keptScores[image.path];
      delete keptModified[image.path];
    }
    set({ scores: keptScores, modified: keptModified });
  },
}));
