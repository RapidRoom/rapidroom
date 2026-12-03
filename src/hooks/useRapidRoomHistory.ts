import { useEffect } from 'react';
import { debouncedSave } from './useEditorActions';
import { useEditorStore } from '../store/useEditorStore';
import { isApplyingLoadedHistory, isFlushingForSave, useSavedHistoryStore } from '../utils/savedHistory';

/**
 * Save the photo's `.rrhistory` when History changes without a new edit: a jump to an earlier
 * step, a pushed step whose adjustments were already autosaved, or a snapshot change (#306).
 */
export function useSavedHistorySync() {
  useEffect(() => {
    const saveCurrentStep = () => {
      const editor = useEditorStore.getState();
      const path = editor.selectedImage?.path;
      const saved = useSavedHistoryStore.getState();
      // Not while the History is being read: opening a photo never writes it.
      if (!path || !editor.selectedImage?.isReady || saved.path !== path || !saved.writable) return;
      debouncedSave(path, editor.history[editor.historyIndex]);
    };
    const unsubscribeEditor = useEditorStore.subscribe((state, previous) => {
      if (
        state.selectedImage?.path !== previous.selectedImage?.path ||
        isFlushingForSave() ||
        isApplyingLoadedHistory()
      )
        return;
      if (state.history !== previous.history || state.historyIndex !== previous.historyIndex) saveCurrentStep();
    });
    const unsubscribeSaved = useSavedHistoryStore.subscribe((state, previous) => {
      if (isApplyingLoadedHistory()) return;
      if (state.path === previous.path && state.snapshots !== previous.snapshots) saveCurrentStep();
    });
    return () => {
      unsubscribeEditor();
      unsubscribeSaved();
    };
  }, []);
}
