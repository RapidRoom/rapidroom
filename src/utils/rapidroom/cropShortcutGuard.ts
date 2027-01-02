import { OPEN_DIALOG, useUIStore } from '../../store/useUIStore';
import { Panel } from '../../types/ui';

/** Live checks for the crop-overlay shortcut. Embedded Lens/Transform panels never register it. */
export function cropOverlayShortcutBlocked(): boolean {
  const ui = useUIStore.getState();
  return (
    ui.activeView !== 'editor' ||
    ui.isSettingsOpen ||
    ui.activePanel !== Panel.Crop ||
    ui.openModals > 0 ||
    ui.isCreateFolderModalOpen ||
    ui.isRenameFolderModalOpen ||
    ui.isRenameFileModalOpen ||
    ui.isImportModalOpen ||
    ui.isCopyPasteSettingsModalOpen ||
    ui.confirmModalState.isOpen ||
    ui.mergeModalState.isOpen ||
    ui.cullingModalState.isOpen ||
    ui.collageModalState.isOpen ||
    ui.denoiseModalState.isOpen ||
    document.activeElement?.closest('input,textarea,select,[contenteditable="true"]') != null ||
    document.querySelector(OPEN_DIALOG) != null
  );
}
