import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { Invokes } from '../../types/invokes';
import { photosLeft } from '../filterExitUndo';
import { noteLibraryWriteFailure, trackCommand } from '../libraryMetadataWrites';
import { baseName, reportLibraryError } from '../libraryOps';
import { NOTHING_STEPPED, recordLibraryChange, type LibraryChange } from '../libraryUndo';
import { reportNewer } from './newerStays';
import { reportUnsaved, type UnsavedPhoto } from './unsavedPhotos';
import { valueLine } from './valueLine';

// #1329: the date of a photo and the clock shift of a folder as Library undo steps.

interface SavedDate {
  value: string | null;
  /** The photo, and the other half of its pair. */
  paths: string[];
  before?: Array<string | null>;
}

interface DatesRestored {
  restored: string[];
  changed: string[];
  gone: string[];
  unsaved: UnsavedPhoto[];
}

/** Virtual copies have the date of their photo. */
const showDates = (dates: Map<string, string | null>) =>
  useLibraryStore.getState().setLibrary(({ imageList }) => ({
    imageList: imageList.map((image) => {
      const date = dates.get(image.path.split('?vc=')[0]);
      return date === undefined ? image : { ...image, capture_time_override: date };
    }),
  }));

const recordPhotoDate = ({ value, paths, before = [] }: SavedDate, at: number) => {
  const photos = paths.map((path, index) => ({ path, before: before[index] ?? null }));
  if (photos.every((photo) => photo.before === value)) return;
  let gone = 0;
  const restore = async (isUndo: boolean) => {
    const left = new Set(await photosLeft(paths));
    const times = photos
      .filter(({ path }) => left.has(path))
      .map(({ path, before }) => (isUndo ? { path, from: value, to: before } : { path, from: before, to: value }));
    const answer = await trackCommand(invoke<DatesRestored>(Invokes.RestoreCaptureTimes, { times }));
    const restored = new Set(answer.restored);
    showDates(new Map(times.filter(({ path }) => restored.has(path)).map(({ path, to }) => [path, to])));
    gone = paths.length - left.size + answer.gone.length;
    reportNewer(answer.changed);
    if (answer.unsaved.length > 0) noteLibraryWriteFailure();
    reportUnsaved(answer.unsaved, paths);
    if (restored.size > 0) return true;
    return answer.unsaved.length > 0 ? false : NOTHING_STEPPED;
  };
  const step = (isUndo: boolean) => () =>
    restore(isUndo).catch((err) => {
      reportLibraryError(err);
      return false;
    });
  const change: LibraryChange = {
    label: i18n.t('captureTime.undo.photo', { name: baseName(paths[0]) }),
    get passesOn() {
      return gone === paths.length;
    },
    countGone: async () => gone,
    undo: step(true),
    redo: step(false),
  };
  recordLibraryChange(change, at);
};

const inDateLine = valueLine();
/** Sets the date of a photo, or removes it with null. Gives what was saved; nothing when the photo was deleted. */
export const setPhotoDate = (path: string, date: string | null) =>
  inDateLine([path], async ([now], { at }) => {
    const saved = await invoke<SavedDate>(Invokes.SetCaptureTimeOverride, { path: now, captureTimeOverride: date });
    showDates(new Map(saved.paths.map((photo) => [photo, saved.value])));
    recordPhotoDate(saved, at);
    return saved.value;
  });

const shiftOf = (folder: string) =>
  useSettingsStore.getState().appSettings?.folderCaptureTimeShiftMinutes?.[folder] ?? 0;

const saveShift = async (folder: string, minutes: number) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (!appSettings) return;
  const values = { ...appSettings.folderCaptureTimeShiftMinutes };
  if (minutes) values[folder] = minutes;
  else delete values[folder];
  await handleSettingsChange({ ...appSettings, folderCaptureTimeShiftMinutes: values });
};

/** The clock shift of a folder is a setting: no file changes, and the folder can be offline. */
export const setFolderShift = async (folder: string, minutes: number) => {
  const before = shiftOf(folder);
  const change = (from: number, to: number) => async () => {
    if (shiftOf(folder) !== from) {
      reportNewer([folder]);
      return NOTHING_STEPPED;
    }
    await saveShift(folder, to);
  };
  const saving = saveShift(folder, minutes);
  if (before !== minutes)
    recordLibraryChange({
      label: i18n.t('captureTime.undo.folder', { name: baseName(folder) }),
      undo: change(minutes, before),
      redo: change(before, minutes),
    });
  await saving;
};
