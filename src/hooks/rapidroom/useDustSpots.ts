import { invoke } from '@tauri-apps/api/core';
import { useCallback, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { Invokes } from '../../types/invokes';
import { Mask } from '../../types/masks';
import type { Adjustments, AiPatch } from '../../utils/adjustments';
import { globalImageCache } from '../../utils/ImageLRUCache';
import { guardOfflineCommand } from '../../utils/offlinePolicy';
import { sendBatchEdit, startBatchEdit } from '../../utils/rapidroom/batchEdits';
import { errorText } from '../../utils/errors';
import { reportUnsaved, withoutUnsaved, type UnsavedPhoto } from '../../utils/rapidroom/unsavedPhotos';
import { waitForLibraryUndo } from '../../utils/rapidroom/resultsWait';
import { reloadAdjustmentsForPaths, useEditorActions } from '../useEditorActions';

interface FoundDust {
  patches: AiPatch[];
  isTooOpen: boolean;
}

interface DustReport {
  photos: number;
  spots: number;
  otherCamera: number;
  unsaved?: UnsavedPhoto[];
}

/** The geometry and where the retouches are; not their pictures. */
const placesOf = (adjustments: Adjustments) => ({
  ...adjustments,
  masks: [],
  aiPatches: (adjustments.aiPatches || []).map((patch) => ({ ...patch, patchData: null })),
});

const hasHealSpot = (patches: AiPatch[] | undefined) =>
  !!patches?.some((patch) => patch.visible && patch.subMasks.some((subMask) => subMask.type === Mask.Heal));

export function useDustSpots() {
  const { t } = useTranslation();
  const { setAdjustments } = useEditorActions();
  const [isBusy, setIsBusy] = useState(false);
  const path = useEditorStore((state) => state.selectedImage?.path);
  // A photo from the cache is ready before the backend has loaded it again.
  const isReady = useEditorStore(
    ({ selectedImage }) => !!selectedImage?.isReady && selectedImage.loadGeneration !== undefined,
  );
  const canHealOthers = useEditorStore((state) => hasHealSpot(state.adjustments.aiPatches));
  const hasOthers = useLibraryStore((state) => state.multiSelectedPaths.some((selected) => selected !== path));

  const run = useCallback(
    async (work: () => Promise<void>) => {
      setIsBusy(true);
      try {
        await work();
      } catch (error) {
        toast.error(t('editor.spots.failed', { error: errorText(error) }));
      } finally {
        setIsBusy(false);
      }
    },
    [t],
  );

  const findDust = useCallback(
    () =>
      run(async () => {
        const { selectedImage, adjustments } = useEditorStore.getState();
        if (!selectedImage) return;
        const { patches, isTooOpen } = await invoke<FoundDust>(Invokes.FindDustSpots, {
          jsAdjustments: placesOf(adjustments),
          name: t('editor.spots.dust'),
        });
        await waitForLibraryUndo(selectedImage.path);
        if (useEditorStore.getState().selectedImage?.path !== selectedImage.path) return;
        if (patches.length === 0) {
          toast.info(isTooOpen ? t('editor.spots.tooOpen') : t('editor.spots.noneFound'));
          return;
        }
        setAdjustments(
          (previous) => ({ ...previous, aiPatches: [...(previous.aiPatches || []), ...patches] }),
          t('editor.spots.find'),
        );
      }),
    [run, setAdjustments, t],
  );

  const healInSelected = useCallback(
    () =>
      run(async () => {
        const { selectedImage, adjustments } = useEditorStore.getState();
        const paths = useLibraryStore.getState().multiSelectedPaths.filter((other) => other !== selectedImage?.path);
        if (!selectedImage || paths.length === 0 || !guardOfflineCommand(Invokes.HealDustInPaths)) return;
        const edit = startBatchEdit('dust', paths);
        const work = sendBatchEdit(edit, paths, (batch) =>
          invoke<DustReport>(Invokes.HealDustInPaths, {
            jsAdjustments: placesOf(adjustments),
            name: t('editor.spots.dust'),
            ...batch,
          }),
        ).finally(() => {
          paths.forEach((other) => globalImageCache.delete(other));
          return reloadAdjustmentsForPaths(paths, { path: selectedImage.path, adjustments }, edit);
        });
        void edit?.finish(work);
        const report: DustReport | undefined = await work;
        // All the photos were deleted meanwhile.
        if (!report) return;
        const { photos, spots, otherCamera, unsaved = [] } = report;
        reportUnsaved(unsaved, paths);
        if (unsaved.length > 0 && withoutUnsaved(paths, unsaved).length === 0) return;
        const lines = [
          spots ? t('editor.spots.healedInOthers', { spots, photos }) : t('editor.spots.noneInOthers'),
          ...(otherCamera ? [t('editor.spots.otherCamera', { photos: otherCamera })] : []),
        ];
        toast.info(lines.join(' '));
      }),
    [run, t],
  );

  return { isBusy, isReady, canHealOthers, hasOthers, findDust, healInSelected };
}
