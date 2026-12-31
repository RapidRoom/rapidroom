import { useEffect } from 'react';
import { useEditorStore } from '../../store/useEditorStore';
import { usableActivePanel, useUIStore } from '../../store/useUIStore';
import { useVideoRetouch } from '../../store/videoIntegration';
import { Panel } from '../../types/ui';

/**
 * The threshold while "Visualize Spots" is on, else null. The view belongs to one photo and to the
 * retouch panel: with another photo or without the panel it is off, and stays off.
 */
export function useSpotsView(): number | null {
  const path = useEditorStore((state) => state.selectedImage?.path ?? null);
  const shownFor = useEditorStore((state) => state.spotsViewFor);
  const threshold = useEditorStore((state) => state.spotsThreshold);
  const isRetouching = useUIStore((state) => state.activeView === 'editor' && usableActivePanel(state) === Panel.Ai);
  const isVideo = useVideoRetouch();
  const isOn = shownFor !== null && shownFor === path && isRetouching && !isVideo;

  useEffect(() => {
    if (shownFor !== null && !isOn) useEditorStore.getState().setEditor({ spotsViewFor: null });
  }, [shownFor, isOn]);
  useEffect(() => () => useEditorStore.getState().setEditor({ spotsViewFor: null }), []);

  return isOn ? threshold : null;
}

export const toggleSpotsView = () =>
  useEditorStore.getState().setEditor((state) => ({
    spotsViewFor: state.spotsViewFor === null ? (state.selectedImage?.path ?? null) : null,
  }));
