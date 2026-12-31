import { save, type SaveDialogOptions } from '@tauri-apps/plugin-dialog';
import { useSettingsStore } from '../../store/useSettingsStore';
import { folderOf, joinPath } from '../../store/useVideoStore';

/** The save window for preset files. It opens in the folder the last preset was saved to. */
export async function savePresetDialog(name: string, options: SaveDialogOptions): Promise<string | null> {
  const folder = useSettingsStore.getState().appSettings?.lastPresetFolder;
  const fileName = name.replace(/[<>:"/\\|?*]/g, '_');
  const filePath = await save({ ...options, defaultPath: folder ? joinPath(folder, fileName) : fileName });

  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (filePath && appSettings && folderOf(filePath) !== folder) {
    void handleSettingsChange({ ...appSettings, lastPresetFolder: folderOf(filePath) });
  }
  return filePath;
}
