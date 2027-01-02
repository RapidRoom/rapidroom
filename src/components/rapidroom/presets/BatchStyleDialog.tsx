import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import i18n from 'i18next';
import { create } from 'zustand';
import { toast } from 'react-toastify';
import Button from '../../ui/Button';
import UndoToast from '../../ui/UndoToast';
import { useEditorStore } from '../../../store/useEditorStore';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useModalGate } from '../../../store/useUIStore';
import type { Preset } from '../../../types/editor';
import { cacheAppliedPreset, waitForAppliedPresetWrites } from '../../../utils/appliedPreset';
import {
  flushEditorDraftForImage,
  importEnded,
  markEditorDraftPersisted,
  waitForPendingEditorSaves,
} from '../../../utils/editorAutosave';
import { globalImageCache } from '../../../utils/ImageLRUCache';
import { trackCommand } from '../../../utils/libraryMetadataWrites';
import { modalRoot } from '../../../utils/modalRoot';
import { followPhotos, onPhotosRenamed } from '../../../utils/photoWriteQueue';
import { startBatchEdit, undoBatchEdit, type BatchEdit } from '../../../utils/rapidroom/batchEdits';
import { reportUnsaved, unsavedEdits } from '../../../utils/rapidroom/unsavedPhotos';
import { recordRecentPreset } from '../../../utils/rapidroom/recentPresets';
import { applyStyleToSelection, type BatchStyleControls, type StyleEdit } from '../../../utils/rapidroom/batchStyles';
import { presetLeftOutText } from '../../../utils/rapidroom/presetLeftOut';
import { loadSavedHistory } from '../../../utils/savedHistory';

type BatchDialog =
  | { kind: 'pick'; paths: string[]; presets: Preset[] }
  | { kind: 'large' | 'full'; count: number; answer(confirmed: boolean): void }
  | { kind: 'progress'; phase: 'reading' | 'writing'; current: number; total: number; cancel?(): void };

const useBatchDialog = create<{ dialog: BatchDialog | null }>(() => ({ dialog: null }));
const show = (dialog: BatchDialog | null) => useBatchDialog.setState({ dialog });
let busy = false;

export function chooseBatchStyle(paths: string[], presets: Preset[]): void {
  if (!busy) show({ kind: 'pick', paths, presets });
}

// A rename can end while the user still looks for the Style.
onPhotosRenamed((follow) => {
  const { dialog } = useBatchDialog.getState();
  if (dialog?.kind === 'pick') show({ ...dialog, paths: dialog.paths.flatMap((path) => follow(path) ?? []) });
});

function updatePhoto({ path, after }: StyleEdit) {
  globalImageCache.delete(path);
  const library = useLibraryStore.getState();
  if (library.libraryActivePath === path) {
    library.setLibrary({ libraryActiveAdjustments: after.adjustments });
  }
  const editor = useEditorStore.getState();
  if (editor.selectedImage?.path === path && editor.selectedImage.isReady) {
    cacheAppliedPreset(path, after.record, after.adjustments, after.stack);
    markEditorDraftPersisted(path, after.adjustments);
    editor.resetHistory(after.adjustments, path);
    void loadSavedHistory(path);
  }
}

const OPENING_ERROR = 'The photo is still opening in the Editor. Try again once it has loaded.';

// Like paste: while the Editor loads a photo it may hold the previous recipe and save it over this write later.
function photoStillOpening(paths: string[]): string | null {
  const image = useEditorStore.getState().selectedImage;
  return image && !image.isReady && paths.includes(image.path) ? image.path : null;
}

async function settlePhotoWrites() {
  // An import holds edits back: read without them, the Style would write over them.
  await importEnded();
  flushEditorDraftForImage(useEditorStore.getState().selectedImage);
  await waitForAppliedPresetWrites();
  await waitForPendingEditorSaves();
}

/** One batch, with one Undo step. */
export async function applyBatchStyle(
  paths: string[],
  preset: Preset,
  controls: Pick<BatchStyleControls, 'amount' | 'signal' | 'progress' | 'confirm'>,
) {
  if (busy) throw new Error('A Style is being applied to other photos. Try again once that is done.');
  busy = true;
  const followed = followPhotos([...new Set(paths)]);
  try {
    // Until the first photos have their turn in the queue, closing the app would not know of the Style.
    const loading = photoStillOpening(await trackCommand(settlePhotoWrites().then(followed.settledNames)));
    let step: BatchEdit | null = null;
    const applying = applyStyleToSelection(
      followed.photos.filter(({ path }) => path !== loading),
      preset,
      i18n.t('batchStyles.history', { name: preset.name }),
      {
        ...controls,
        updated: updatePhoto,
        startWriting: () => {
          step = startBatchEdit('style', followed.names(), false)!;
          void step.finish(applying);
          return { batches: [{ id: step.id, undone: false }] };
        },
      },
    );
    const result = await applying;
    if (loading && !(result.canceled && !result.succeeded.length && !result.failed.length))
      result.failed.push({ path: loading, error: OPENING_ERROR });
    if (result.succeeded.length) recordRecentPreset(preset.id);
    return { result, step: step as BatchEdit | null };
  } finally {
    followed.stop();
    busy = false;
  }
}

export async function runBatchStyle(paths: string[], preset: Preset): Promise<void> {
  if (busy) return;
  const controller = new AbortController();
  const cancel = () => controller.abort();
  const progress = (phase: 'reading' | 'writing', current: number, total: number) =>
    show({ kind: 'progress', phase, current, total, cancel });
  progress('reading', 0, paths.length);
  try {
    const { result, step } = await applyBatchStyle(paths, preset, {
      signal: controller.signal,
      progress,
      confirm: (kind, count) => new Promise((answer) => show({ kind, count, answer })),
    });
    const { succeeded, failed, skipped, canceled } = result;
    if (canceled && !succeeded.length && !failed.length && !skipped) return;
    const message = [
      i18n.t('batchStyles.applied', { count: succeeded.length }),
      failed.length > 0 && i18n.t('batchStyles.failed', { count: failed.length }),
      skipped > 0 && i18n.t('batchStyles.skipped', { count: skipped }),
      canceled && i18n.t('batchStyles.canceled'),
    ]
      .filter(Boolean)
      .join(' · ');
    if (succeeded.length) {
      toast(
        ({ closeToast }) => (
          <UndoToast
            message={message}
            undoLabel={i18n.t('contextMenus.editor.undo')}
            onUndo={() => step && void undoBatchEdit(step).catch((error) => toast.error(String(error)))}
            closeToast={closeToast}
          />
        ),
        { autoClose: false, closeOnClick: false },
      );
    } else {
      toast(message);
    }
    reportUnsaved(unsavedEdits(failed), paths);
  } catch (error) {
    toast.error(String(error));
  } finally {
    show(null);
  }
}

function StylePicker({ paths, presets }: { paths: string[]; presets: Preset[] }) {
  const { t } = useTranslation();
  const [query, setQuery] = useState('');
  const needle = query.trim().toLocaleLowerCase();
  const matches = presets.filter((preset) => preset.name.toLocaleLowerCase().includes(needle));
  return (
    <>
      <input
        aria-label={t('editor.presets.search')}
        placeholder={t('editor.presets.search')}
        value={query}
        onChange={(event) => setQuery(event.target.value)}
        className="w-full rounded-md border border-border-color bg-bg-primary px-3 py-2"
        autoFocus
      />
      <div className="mt-3 max-h-64 overflow-y-auto">
        {!matches.length && <p className="px-3 py-2">{t('batchStyles.empty')}</p>}
        {matches.map((preset) => (
          <button
            key={preset.id}
            type="button"
            title={presetLeftOutText(preset) ?? undefined}
            className="block w-full rounded-md px-3 py-2 text-start hover:bg-card-active"
            onClick={() => void runBatchStyle(paths, preset)}
          >
            {preset.name}
          </button>
        ))}
      </div>
    </>
  );
}

export default function BatchStyleDialog() {
  const { t } = useTranslation();
  const dialog = useBatchDialog((state) => state.dialog);
  const ref = useRef<HTMLDialogElement>(null);
  const close = () => {
    if (dialog?.kind === 'progress') dialog.cancel?.();
    else if (dialog?.kind === 'full' || dialog?.kind === 'large') dialog.answer(false);
    else show(null);
  };
  const open = dialog !== null;
  // It goes away at once. Ctrl+Z right after it takes the Style back.
  useModalGate(open, close, 0);
  const kind = dialog?.kind;
  useEffect(() => {
    if (open && !ref.current?.open) ref.current?.showModal();
  }, [open]);
  useEffect(() => {
    if (kind === 'large' || kind === 'full') ref.current?.querySelector('button')?.focus();
  }, [kind]);
  if (!dialog) return null;
  return createPortal(
    <dialog
      ref={ref}
      aria-labelledby="batch-style-title"
      onCancel={(event) => {
        event.preventDefault();
        close();
      }}
      className="m-auto w-[min(28rem,90vw)] rounded-lg bg-surface p-6 text-text-primary shadow-xl backdrop:bg-black/40"
    >
      <h2 id="batch-style-title" className="mb-4 text-lg font-semibold">
        {t('batchStyles.apply')}
      </h2>
      {dialog.kind === 'pick' && <StylePicker paths={dialog.paths} presets={dialog.presets} />}
      {dialog.kind === 'large' && <p>{t('batchStyles.large', { count: dialog.count })}</p>}
      {dialog.kind === 'full' && <p>{t('batchStyles.full', { count: dialog.count })}</p>}
      {dialog.kind === 'progress' && (
        <div role="status">
          <span>
            {dialog.phase === 'reading'
              ? t('batchStyles.reading', { current: dialog.current, total: dialog.total })
              : t('batchStyles.writing', { current: dialog.current, total: dialog.total })}
          </span>
          <progress className="mt-2 block w-full" max={Math.max(1, dialog.total)} value={dialog.current} />
        </div>
      )}
      <div className="mt-5 flex justify-end gap-2">
        {(dialog.kind !== 'progress' || dialog.cancel) && (
          <Button variant="ghost" onClick={close}>
            {t('modals.confirm.cancel')}
          </Button>
        )}
        {(dialog.kind === 'large' || dialog.kind === 'full') && (
          <Button onClick={() => dialog.answer(true)}>
            {dialog.kind === 'full' ? t('batchStyles.skip') : t('batchStyles.apply')}
          </Button>
        )}
      </div>
    </dialog>,
    modalRoot(),
  );
}
