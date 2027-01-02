import { useMemo } from 'react';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useWaitingStars } from '../../utils/rapidroom/pendingValues';

/** The ratings with those given while their photos are still renamed or moved. Only for showing them. */
export const useShownRatings = (): Record<string, number> => {
  const ratings = useLibraryStore((state) => state.imageRatings);
  const waiting = useWaitingStars((state) => state.stars);
  return useMemo(() => (Object.keys(waiting).length ? { ...ratings, ...waiting } : ratings), [ratings, waiting]);
};
