import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { Invokes } from '../../types/invokes';
import {
  captureFolder,
  displayCaptureClock,
  folderCaptureShift,
  formatClockOffset,
  normalizeCaptureOverride,
  SHIFT_ADDS_TO_PHOTO_DATE,
  type CaptureExif,
} from '../../utils/captureTime';
import { guardOfflineCommand } from '../../utils/offlinePolicy';
import Text from './Text';
import { TextColors, TextVariants } from '../../types/typography';

interface Props {
  path: string;
  exif: CaptureExif;
  editable?: boolean;
  override?: string | null;
}

export default function CaptureTime({ path, exif, editable = false, override }: Props) {
  const { t } = useTranslation();
  const shifts = useSettingsStore((s) => s.appSettings?.folderCaptureTimeShiftMinutes);
  const shift = folderCaptureShift(path, shifts);
  const [localOverride, setLocalOverride] = useState(override ?? null);
  const clock = displayCaptureClock(exif, shift, localOverride);
  const [open, setOpen] = useState(false);
  const [hours, setHours] = useState('0');
  const [editFolder, setEditFolder] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [photoOpen, setPhotoOpen] = useState(false);
  const [photoDraft, setPhotoDraft] = useState('');
  const [photoSaving, setPhotoSaving] = useState(false);
  const [photoError, setPhotoError] = useState('');
  const dialogGeneration = useRef(0);
  const photoGeneration = useRef(0);
  const folder = captureFolder(path);
  const minutes = Number(hours) * 60;
  const valid =
    hours.trim() !== '' &&
    Number.isFinite(minutes) &&
    Math.abs(minutes) <= 2880 &&
    Math.abs(minutes - Math.round(minutes)) < 1e-7;
  const normalizedDraft = normalizeCaptureOverride(photoDraft);
  const shownShift = localOverride && !SHIFT_ADDS_TO_PHOTO_DATE ? 0 : shift;
  const dateText = clock
    ? `${clock.date} ${clock.time}${!shownShift && clock.zone ? ` ${clock.zone}` : ''}${
        shownShift ? ` · ${t('captureTime.shifted', { shift: formatClockOffset(shownShift) })}` : ''
      }`
    : exif?.DateTimeOriginal || '-';

  useEffect(() => {
    setLocalOverride(override ?? null);
  }, [path, override]);

  useEffect(() => {
    dialogGeneration.current++;
    photoGeneration.current++;
    setOpen(false);
    setPhotoOpen(false);
    setSaving(false);
    setPhotoSaving(false);
    return () => {
      dialogGeneration.current++;
      photoGeneration.current++;
    };
  }, [folder]);

  const closeDialog = () => {
    dialogGeneration.current++;
    setOpen(false);
    setSaving(false);
  };

  const closePhotoDialog = () => {
    photoGeneration.current++;
    setPhotoOpen(false);
    setPhotoSaving(false);
    setPhotoError('');
  };

  const save = async () => {
    if (!valid || saving || editFolder !== folder) return;
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (!appSettings) return;
    const generation = dialogGeneration.current;
    setSaving(true);
    try {
      const values = { ...appSettings.folderCaptureTimeShiftMinutes };
      if (Math.round(minutes)) values[folder] = Math.round(minutes);
      else delete values[folder];
      await handleSettingsChange({ ...appSettings, folderCaptureTimeShiftMinutes: values });
      if (dialogGeneration.current === generation) closeDialog();
    } finally {
      if (dialogGeneration.current === generation) setSaving(false);
    }
  };

  const savePhotoOverride = async (value: string | null) => {
    const normalized = value === null ? null : normalizeCaptureOverride(value);
    if (photoSaving || (value !== null && !normalized)) return;
    const generation = photoGeneration.current;
    setPhotoSaving(true);
    setPhotoError('');
    try {
      // The date belongs to the physical photo: its virtual copies and the other half of a
      // RAW+JPEG pair get it too.
      const saved = await invoke<{ value: string | null; paths: string[] }>(Invokes.SetCaptureTimeOverride, {
        path,
        captureTimeOverride: normalized,
      });
      if (photoGeneration.current !== generation) return;
      setLocalOverride(saved.value);
      const changed = new Set(saved.paths);
      const { imageList, setLibrary } = useLibraryStore.getState();
      setLibrary({
        imageList: imageList.map((image) =>
          changed.has(image.path.split('?vc=')[0]) ? { ...image, capture_time_override: saved.value } : image,
        ),
      });
      closePhotoDialog();
    } catch (error) {
      if (photoGeneration.current === generation) {
        setPhotoError(t('captureTime.overrideSaveFailed', { error: String(error) }));
      }
    } finally {
      if (photoGeneration.current === generation) setPhotoSaving(false);
    }
  };

  return (
    <div className="flex flex-col gap-1">
      <Text variant={TextVariants.small} color={TextColors.secondary} data-testid="capture-time">
        {dateText}
        {!!localOverride && ` · ${t('captureTime.overridden')}`}
      </Text>
      {!!shownShift && clock?.zone && (
        <Text variant={TextVariants.small} color={TextColors.secondary}>
          {t('captureTime.cameraZone', { zone: clock.zone })}
        </Text>
      )}
      {editable && (
        <>
          <button
            className="text-xs text-accent hover:underline text-left"
            onClick={() => {
              dialogGeneration.current++;
              setHours(String(shift / 60));
              setEditFolder(folder);
              setSaving(false);
              setOpen(true);
            }}
          >
            {t('captureTime.folderShift')}
          </button>
          <button
            className="text-xs text-accent hover:underline text-left"
            onClick={() => {
              if (!guardOfflineCommand(Invokes.SetCaptureTimeOverride)) return;
              photoGeneration.current++;
              const original = displayCaptureClock(exif, shift);
              setPhotoDraft(localOverride ?? (original ? `${original.date}T${original.time}` : ''));
              setPhotoError('');
              setPhotoSaving(false);
              setPhotoOpen(true);
            }}
          >
            {t('captureTime.photoOverride')}
          </button>
        </>
      )}
      {open &&
        createPortal(
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="capture-time-title"
            className="fixed inset-0 z-100 flex items-center justify-center bg-black/40"
            onKeyDown={(event) => {
              event.stopPropagation();
              if (event.key === 'Escape') closeDialog();
            }}
          >
            <form
              className="bg-surface border border-border rounded-xl p-6 w-full max-w-md space-y-4 shadow-xl"
              onSubmit={(event) => {
                event.preventDefault();
                void save();
              }}
            >
              <h2 id="capture-time-title" className="text-lg font-semibold">
                {t('captureTime.folderShift')}
              </h2>
              <p className="text-sm break-all">{folder}</p>
              <p className="text-sm text-text-secondary">{t('captureTime.description')}</p>
              <label className="flex flex-col gap-2 text-sm">
                {t('captureTime.hours')}
                <input
                  autoFocus
                  aria-label={t('captureTime.hours')}
                  type="number"
                  min="-48"
                  max="48"
                  step="any"
                  value={hours}
                  onChange={(event) => setHours(event.target.value)}
                  className="bg-bg-primary border border-border rounded px-3 py-2"
                />
              </label>
              <p className="text-sm text-text-secondary">{t('captureTime.example')}</p>
              <div className="flex justify-end gap-3">
                <button type="button" className="px-3 py-2 rounded hover:bg-bg-primary" onClick={closeDialog}>
                  {t('captureTime.cancel')}
                </button>
                <button
                  type="submit"
                  disabled={!valid || saving}
                  className="px-3 py-2 rounded bg-accent text-button-text disabled:opacity-40"
                >
                  {t('captureTime.save')}
                </button>
              </div>
            </form>
          </div>,
          document.body,
        )}
      {photoOpen &&
        createPortal(
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="photo-capture-time-title"
            className="fixed inset-0 z-100 flex items-center justify-center bg-black/40"
            onKeyDown={(event) => {
              event.stopPropagation();
              if (event.key === 'Escape') closePhotoDialog();
            }}
          >
            <form
              className="bg-surface border border-border rounded-xl p-6 w-full max-w-md space-y-4 shadow-xl"
              onSubmit={(event) => {
                event.preventDefault();
                void savePhotoOverride(photoDraft);
              }}
            >
              <h2 id="photo-capture-time-title" className="text-lg font-semibold">
                {t('captureTime.photoOverride')}
              </h2>
              <p className="text-sm break-all">{path.split('?vc=')[0]}</p>
              <p className="text-sm text-text-secondary">{t('captureTime.overrideDescription')}</p>
              <label className="flex flex-col gap-2 text-sm">
                {t('captureTime.overrideValue')}
                <input
                  autoFocus
                  aria-label={t('captureTime.overrideValue')}
                  type="datetime-local"
                  step="1"
                  value={photoDraft}
                  onChange={(event) => setPhotoDraft(event.target.value)}
                  className="bg-bg-primary border border-border rounded px-3 py-2"
                />
              </label>
              {photoError && (
                <p role="alert" className="text-sm text-red-400">
                  {photoError}
                </p>
              )}
              <div className="flex justify-end gap-3">
                {localOverride && (
                  <button
                    type="button"
                    disabled={photoSaving}
                    className="px-3 py-2 rounded hover:bg-bg-primary mr-auto"
                    onClick={() => void savePhotoOverride(null)}
                  >
                    {t('captureTime.clearOverride')}
                  </button>
                )}
                <button type="button" className="px-3 py-2 rounded hover:bg-bg-primary" onClick={closePhotoDialog}>
                  {t('captureTime.cancel')}
                </button>
                <button
                  type="submit"
                  disabled={!normalizedDraft || photoSaving}
                  className="px-3 py-2 rounded bg-accent text-button-text disabled:opacity-40"
                >
                  {t('captureTime.save')}
                </button>
              </div>
            </form>
          </div>,
          document.body,
        )}
    </div>
  );
}
