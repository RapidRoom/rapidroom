import { create } from 'zustand';
import type { FocusScores } from '../utils/focusScores';

interface FocusScoreState {
  scores: FocusScores;
  merge: (scores: FocusScores) => void;
}

export const useFocusScoreStore = create<FocusScoreState>((set) => ({
  scores: {},
  merge: (scores) => {
    if (Object.keys(scores).length > 0) set((state) => ({ scores: { ...state.scores, ...scores } }));
  },
}));
