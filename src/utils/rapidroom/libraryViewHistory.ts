import { isAwaitingRecipe, useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { isPanelVisible, useUIStore } from '../../store/useUIStore';
import { photoEditHistory } from '../../store/videoIntegration';
import { Panel } from '../../types/ui';
import { canRedoLibraryChange, canUndoLibraryChange, redoLibraryChange, undoLibraryChange } from '../libraryUndo';

const PHOTO_PANELS = [Panel.Adjustments, Panel.Crop, Panel.Masks, Panel.Ai, Panel.Presets, Panel.History];

/** With Auto Sync, a change of the shown photo also overwrites the other selected photos, without an undo step. */
const isAutoSynced = (path: string) =>
  !!useSettingsStore.getState().appSettings?.copyPasteSettings?.autoSync &&
  useLibraryStore.getState().multiSelectedPaths.some((selected) => selected !== path);

/** What Ctrl+Z steps through in the Library: the photo's own edits count while a panel shows them. */
export const libraryViewHistory = () => {
  const path = useEditorStore.getState().selectedImage?.path;
  const ui = useUIStore.getState();
  if (
    path &&
    path === useLibraryStore.getState().libraryActivePath &&
    !isAutoSynced(path) &&
    // Until the clicked photo's recipe arrives, the history is still the previous photo's.
    !isAwaitingRecipe(useEditorStore.getState()) &&
    PHOTO_PANELS.some((panel) => isPanelVisible(ui, panel))
  )
    return photoEditHistory();
  return {
    canUndo: canUndoLibraryChange(),
    canRedo: canRedoLibraryChange(),
    undo: () => void undoLibraryChange(),
    redo: () => void redoLibraryChange(),
  };
};
