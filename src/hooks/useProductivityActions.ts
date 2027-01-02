import { useCallback, useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { dirname } from '@tauri-apps/api/path';
import { open } from '@tauri-apps/plugin-dialog';
import { stackMergedResult } from '../utils/photoStacks';
import { followPhotos } from '../utils/photoWriteQueue';
import { toast } from 'react-toastify';
import { MergeModalState, useUIStore } from '../store/useUIStore';
import { discardDenoiseJob } from '../store/rapidroomUISlices';
import { Invokes } from '../types/invokes';
import { guardOfflineCommand, offlineReason } from '../utils/offlinePolicy';
import type { DenoiseMethod } from '../components/modals/DenoiseModal';
import { useEditorStore } from '../store/useEditorStore';
import { HdrSettings, MergePreview, MergeSettings } from '../types/library';
import { rememberHdrSettings } from '../utils/rapidroom/hdrSettings';

function denoiseExposurePolicies(paths: string[]) {
  const { selectedImage, adjustments } = useEditorStore.getState();
  if (!selectedImage || !paths.includes(selectedImage.path)) return undefined;
  return {
    [selectedImage.path]: {
      baselineExposure: adjustments.baselineExposure,
      cameraExposureCompensation: adjustments.cameraExposureCompensation,
      cameraMatch: adjustments.cameraMatch,
      cameraMatchAmount: adjustments.cameraMatchAmount,
      cameraProfile: adjustments.cameraProfile,
      cameraProfileAmount: adjustments.cameraProfileAmount,
      toneMapper: adjustments.toneMapper,
      colorFitVersion: adjustments.colorFitVersion ?? 0,
    },
  };
}

function isCurrentDenoiseRun(run: number) {
  const { denoiseRun, denoiseModalState } = useUIStore.getState();
  return denoiseRun === run && denoiseModalState.isOpen && denoiseModalState.isProcessing;
}

// The dialog may have been cancelled while the backend was allocating the job.
async function createDenoiseJob(run: number): Promise<number | null> {
  const jobId = await invoke<number>(Invokes.CreateDenoiseJob);
  if (!isCurrentDenoiseRun(run)) {
    await invoke(Invokes.CancelDenoise, { jobId });
    return null;
  }
  useUIStore.getState().setUI((state) => ({ denoiseModalState: { ...state.denoiseModalState, jobId } }));
  return jobId;
}

// Prefix of the backend error for an image saved without its sidecar settings.
const SIDECAR_INCOMPLETE = 'MERGE_SIDECAR_INCOMPLETE:';
// Prefix of the backend error for a save folder that cannot be written to.
const DESTINATION_UNWRITABLE = 'MERGE_DESTINATION_UNWRITABLE:';

export function useProductivityActions(refreshImageList: () => Promise<void>) {
  const setUI = useUIStore((state) => state.setUI);
  const mergeRequest = useRef(0);
  const isMergeOpen = useUIStore((state) => state.mergeModalState.isOpen);
  // An answer that arrives after the window was closed must not reach the next merge.
  useEffect(() => {
    mergeRequest.current++;
  }, [isMergeOpen]);
  // After the backend reports the image saved without its sidecar, saving again
  // only completes that sidecar, so there is no folder to choose.
  const sidecarPending = useRef(false);
  // Set after a failed save or an unwritable source folder: save asks for a folder.
  const chooseFolder = useRef(false);

  const updateMerge = useCallback(
    (patch: Partial<MergeModalState>) => {
      setUI((state) => ({ mergeModalState: { ...state.mergeModalState, ...patch } }));
    },
    [setUI],
  );

  const handleStartMerge = useCallback(async () => {
    if (!guardOfflineCommand(Invokes.StartMerge)) return;
    const request = ++mergeRequest.current;
    sidecarPending.current = false;
    chooseFolder.current = false;
    const { kind, settings, sourcePaths } = useUIStore.getState().mergeModalState;
    updateMerge({
      error: null,
      isProcessing: true,
      isSaved: false,
      isUpdatingPreview: false,
      preview: null,
      progressMessage: null,
    });
    try {
      const preview: MergePreview = await invoke(Invokes.StartMerge, { kind, paths: sourcePaths, settings });
      if (request !== mergeRequest.current || !useUIStore.getState().mergeModalState.isOpen) return;
      updateMerge({ isProcessing: false, preview, progressMessage: null });
    } catch (err) {
      if (request !== mergeRequest.current || !useUIStore.getState().mergeModalState.isOpen) return;
      updateMerge({ error: String(err), isProcessing: false, progressMessage: null });
    }
  }, [updateMerge]);

  const handleMergeSettingsChange = useCallback(
    async (settings: MergeSettings) => {
      const request = ++mergeRequest.current;
      // New settings mean a new image, so there is no unfinished sidecar to complete.
      sidecarPending.current = false;
      const previousSettings = useUIStore.getState().mergeModalState.settings;
      updateMerge({ isSaved: false, isUpdatingPreview: true, settings });
      try {
        const preview: MergePreview = await invoke(Invokes.UpdateMergePreview, { settings });
        if (request !== mergeRequest.current) return;
        updateMerge({ isUpdatingPreview: false, preview });
        if (useUIStore.getState().mergeModalState.kind === 'hdr') rememberHdrSettings(settings as HdrSettings);
      } catch (err) {
        if (request !== mergeRequest.current) return;
        console.error('Failed to update the merge preview:', err);
        toast.error(String(err));
        updateMerge({ isUpdatingPreview: false, settings: previousSettings });
      }
    },
    [updateMerge],
  );

  const handleSaveMerge = useCallback(async (): Promise<string | null> => {
    const { settings, sourcePaths } = useUIStore.getState().mergeModalState;
    const sources = followPhotos(sourcePaths);
    const isCancelled = () => useUIStore.getState().mergeModalState.isCancellingSave;
    const sourceDir = sourcePaths[0] ? await dirname(sourcePaths[0]) : null;
    const pickFolder = async () => {
      const folder = await open({ directory: true, defaultPath: sourceDir ?? undefined });
      return isCancelled() ? null : folder;
    };
    const save = (destinationDir: string | null): Promise<string> =>
      invoke(Invokes.SaveMerge, { settings, destinationDir });
    try {
      updateMerge({ isSaved: false, isSaving: true });
      let savedPath: string;
      if (sidecarPending.current) {
        savedPath = await save(null);
      } else if (chooseFolder.current) {
        const destinationDir = await pickFolder();
        if (!destinationDir) return null;
        updateMerge({ error: null });
        savedPath = await save(destinationDir);
      } else {
        // As before: save next to the first source, and ask for a folder only
        // when that one cannot be written to.
        updateMerge({ error: null });
        try {
          savedPath = await save(sourceDir);
        } catch (err) {
          if (!String(err).includes(DESTINATION_UNWRITABLE)) throw err;
          chooseFolder.current = true;
          const destinationDir = await pickFolder();
          if (!destinationDir) return null;
          savedPath = await save(destinationDir);
        }
      }
      sidecarPending.current = false;
      chooseFolder.current = false;
      await sources.withNames((names) => stackMergedResult(savedPath, names));
      updateMerge({ isSaved: true });
      if (useUIStore.getState().mergeModalState.kind === 'hdr') rememberHdrSettings(settings as HdrSettings);
      await refreshImageList();
      return savedPath;
    } catch (err) {
      const message = String(err);
      const incomplete = message.includes(SIDECAR_INCOMPLETE);
      sidecarPending.current = incomplete;
      if (isCancelled() && !incomplete) return null;
      // After a failed save, the next one asks where to save.
      if (!incomplete) chooseFolder.current = true;
      toast.error(
        [SIDECAR_INCOMPLETE, DESTINATION_UNWRITABLE].reduce((text, prefix) => {
          const at = text.indexOf(prefix);
          return at === -1 ? text : text.slice(at + prefix.length);
        }, message),
      );
      return null;
    } finally {
      sources.stop();
      updateMerge({ isCancellingSave: false, isSaving: false, progressMessage: null });
    }
  }, [refreshImageList, updateMerge]);

  const handleCancelMergeSave = useCallback(() => {
    updateMerge({ isCancellingSave: true });
    invoke(Invokes.CancelMergeSave).catch((err) => console.error('Failed to cancel saving the merge:', err));
  }, [updateMerge]);

  const handleApplyDenoise = useCallback(
    async (intensity: number, method: DenoiseMethod, sharpen = true, allowModelDownload = false) => {
      const { denoiseModalState, denoiseRun } = useUIStore.getState();
      if (!denoiseModalState.isOpen || denoiseModalState.isProcessing || denoiseModalState.targetPaths.length === 0)
        return;

      discardDenoiseJob(denoiseModalState.jobId);
      const run = denoiseRun + 1;
      setUI((state) => ({
        denoiseRun: run,
        denoiseModalState: {
          ...state.denoiseModalState,
          isProcessing: true,
          isSaved: false,
          jobId: null,
          error: null,
          previewBase64: null,
          originalBase64: null,
          progressMessage: 'Starting engine...',
        },
      }));

      try {
        const exposurePolicies = denoiseExposurePolicies(denoiseModalState.targetPaths);
        const jobId = await createDenoiseJob(run);
        if (jobId === null) return;
        await invoke(Invokes.ApplyDenoising, {
          jobId,
          path: denoiseModalState.targetPaths[0],
          intensity: intensity,
          method: method,
          sharpen,
          exposurePolicies,
          ...(allowModelDownload ? { allowModelDownload } : {}),
        });
      } catch (err) {
        if (isCurrentDenoiseRun(run))
          setUI((state) => ({
            denoiseModalState: { ...state.denoiseModalState, isProcessing: false, error: String(err) },
          }));
      }
    },
    [setUI],
  );

  const handleBatchDenoise = useCallback(
    async (intensity: number, method: DenoiseMethod, paths: string[], sharpen = true, allowModelDownload = false) => {
      if (!guardOfflineCommand(Invokes.BatchDenoiseImages)) return [];
      const { denoiseModalState, denoiseRun } = useUIStore.getState();
      if (!denoiseModalState.isOpen || denoiseModalState.isProcessing || paths.length === 0) return [];
      discardDenoiseJob(denoiseModalState.jobId);
      const run = denoiseRun + 1;
      setUI((state) => ({
        denoiseRun: run,
        denoiseModalState: { ...state.denoiseModalState, isProcessing: true, jobId: null, error: null },
      }));
      try {
        const exposurePolicies = denoiseExposurePolicies(paths);
        const jobId = await createDenoiseJob(run);
        if (jobId === null) return [];
        const savedPaths: string[] = await invoke(Invokes.BatchDenoiseImages, {
          jobId,
          paths,
          intensity,
          method,
          sharpen,
          exposurePolicies,
          ...(allowModelDownload ? { allowModelDownload } : {}),
        });
        await refreshImageList();
        return savedPaths;
      } catch (err) {
        if (isCurrentDenoiseRun(run))
          setUI((state) => ({ denoiseModalState: { ...state.denoiseModalState, error: String(err) } }));
        throw err;
      } finally {
        if (isCurrentDenoiseRun(run))
          setUI((state) => ({ denoiseModalState: { ...state.denoiseModalState, isProcessing: false } }));
      }
    },
    [refreshImageList, setUI],
  );

  const handleSaveDenoisedImage = useCallback(async (): Promise<string> => {
    const { denoiseModalState } = useUIStore.getState();
    if (denoiseModalState.targetPaths.length === 0) throw new Error('No target path');
    if (denoiseModalState.jobId === null) throw new Error('No denoised image to save');
    const { jobId, targetPaths } = denoiseModalState;
    // A dialog that has moved on to another job is not the one being saved.
    const mark = (patch: { isSaving?: boolean; isSaved?: boolean }) =>
      setUI((state) =>
        state.denoiseModalState.jobId === jobId ? { denoiseModalState: { ...state.denoiseModalState, ...patch } } : {},
      );
    mark({ isSaving: true, isSaved: false });
    try {
      const savedPath = await invoke<string>(Invokes.SaveDenoisedImage, { jobId, originalPathStr: targetPaths[0] });
      mark({ isSaved: true });
      await refreshImageList();
      return savedPath;
    } finally {
      mark({ isSaving: false });
    }
  }, [refreshImageList, setUI]);

  const handleSaveCollage = useCallback(
    async (base64Data: string, firstPath: string): Promise<string> => {
      if (!guardOfflineCommand(Invokes.SaveCollage)) throw new Error(offlineReason());
      try {
        const savedPath: string = await invoke(Invokes.SaveCollage, { base64Data, firstPathStr: firstPath });
        await refreshImageList();
        return savedPath;
      } catch (err) {
        console.error('Failed to save collage:', err);
        throw err;
      }
    },
    [refreshImageList],
  );

  return {
    handleCancelMergeSave,
    handleMergeSettingsChange,
    handleApplyDenoise,
    handleBatchDenoise,
    handleSaveDenoisedImage,
    handleSaveCollage,
    handleSaveMerge,
    handleStartMerge,
  };
}
