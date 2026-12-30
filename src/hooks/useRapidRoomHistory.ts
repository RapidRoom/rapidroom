import { useEffect } from 'react';
import { debouncedSave } from './useEditorActions';
import { isResettingHistory, useEditorStore } from '../store/useEditorStore';
import { isApplyingLoadedHistory, isFlushingForSave, useSavedHistoryStore } from '../utils/savedHistory';
import { sameAdjustmentValue } from '../utils/editHistory';

/** Queue a save of the open photo with its History, for a change that is not an edit of its own. */
export function saveCurrentStep(): void {
  const editor = useEditorStore.getState();
  const path = editor.selectedImage?.path;
  const saved = useSavedHistoryStore.getState();
  // Not while the History is being read: opening a photo never writes it.
  if (!path || !editor.selectedImage?.isReady || saved.path !== path || !saved.writable) return;
  const step = editor.history[editor.historyIndex];
  // A step that is not what the editor shows was not made on this photo's recipe.
  if (!step) return;
  if (step !== editor.adjustments && !sameAdjustmentValue(step, editor.adjustments)) return;
  debouncedSave(path, step);
}

/**
 * Save the photo's `.rrhistory` when the current step changes without a new edit: a jump to an earlier
 * step, a pushed step whose adjustments were already autosaved, or a snapshot change (#306).
 */
export function useSavedHistorySync() {
  useEffect(() => {
    const unsubscribeEditor = useEditorStore.subscribe((state, previous) => {
      if (
        state.selectedImage?.path !== previous.selectedImage?.path ||
        isFlushingForSave() ||
        isApplyingLoadedHistory() ||
        isResettingHistory()
      )
        return;
      if (state.history[state.historyIndex] !== previous.history[previous.historyIndex]) saveCurrentStep();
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
