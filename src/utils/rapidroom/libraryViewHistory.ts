import { isAwaitingRecipe, useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { isPanelVisible, useUIStore } from '../../store/useUIStore';
import { photoEditHistory } from '../../store/videoIntegration';
import { Panel } from '../../types/ui';
import { canRedoLibraryChange, canUndoLibraryChange, redoLibraryChange, undoLibraryChange } from '../libraryUndo';

const PHOTO_PANELS = [Panel.Adjustments, Panel.Crop, Panel.Masks, Panel.Ai, Panel.Presets, Panel.History];

export const isPhotoPanelShown = () => PHOTO_PANELS.some((panel) => isPanelVisible(useUIStore.getState(), panel));

/** What Ctrl+Z steps through in the Library: the photo's own edits count while a panel shows them. */
export const libraryViewHistory = () => {
  const path = useEditorStore.getState().selectedImage?.path;
  if (
    path &&
    path === useLibraryStore.getState().libraryActivePath &&
    // Until the clicked photo's recipe arrives, the history is still the previous photo's.
    !isAwaitingRecipe(useEditorStore.getState()) &&
    isPhotoPanelShown()
  )
    return photoEditHistory();
  return {
    canUndo: canUndoLibraryChange(),
    canRedo: canRedoLibraryChange(),
    undo: () => void undoLibraryChange(),
    redo: () => void redoLibraryChange(),
  };
};
