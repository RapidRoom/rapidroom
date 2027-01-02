import { useEffect, useMemo, useRef } from 'react';
import { prefetchHistoryEntry, useEditorStore } from '../../store/useEditorStore';
import { useHoverPreview } from '../useEditorActions';
import { isStepCompareOpen } from '../../utils/rapidroom/compareStep';
import { useRapidRoomDelayedHoverPreview } from '../useRapidRoomPresets';

// Pointing at a History step, or tabbing to it, shows the photo at that step. It only sets
// previewOverride (the preset hover preview), so nothing is saved and no history step is made.
export function useHistoryHoverPreview() {
  const preview = useRapidRoomDelayedHoverPreview(useHoverPreview());
  const hovered = useRef<number | null>(null);

  const controls = useMemo(() => {
    const showEntry = (index: number) => {
      const entry = useEditorStore.getState().history[index];
      if (entry) preview.show(() => entry);
    };
    return {
      show(index: number) {
        // The current step is the photo itself, so there is nothing to render. Beside a compared step,
        // the other side stays the photo as it is now.
        const state = useEditorStore.getState();
        if (index === state.historyIndex || isStepCompareOpen(state)) {
          hovered.current = null;
          preview.leave();
          return;
        }
        hovered.current = index;
        prefetchHistoryEntry(index);
        showEntry(index);
      },
      leave() {
        hovered.current = null;
        preview.leave();
      },
      end() {
        hovered.current = null;
        preview.show(null);
      },
      showEntry,
    };
  }, [preview]);

  useEffect(() => {
    const unsubscribe = useEditorStore.subscribe((state, previous) => {
      const index = hovered.current;
      if (index === null) return;
      // An edit, undo, click or another photo: show the photo as it is now.
      if (
        state.adjustments !== previous.adjustments ||
        state.historyIndex !== previous.historyIndex ||
        state.historySteps !== previous.historySteps ||
        state.selectedImage?.path !== previous.selectedImage?.path ||
        state.compareStep !== previous.compareStep ||
        (state.isSliderDragging && !previous.isSliderDragging)
      ) {
        controls.end();
      } else if (!previous.history[index] && state.history[index]) {
        // A step saved in an earlier session has just been read.
        controls.showEntry(index);
      }
    });
    window.addEventListener('blur', controls.end);
    return () => {
      hovered.current = null;
      unsubscribe();
      window.removeEventListener('blur', controls.end);
    };
  }, [controls]);

  return controls;
}
