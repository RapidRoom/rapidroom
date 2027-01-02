import { useCallback, useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { debouncedSetHistory, isAwaitingRecipe, useEditorStore } from '../store/useEditorStore';
import { useProcessStore } from '../store/useProcessStore';
import { reloadAdjustmentsForPaths, useEditorActions } from './useEditorActions';
import { useCloudAuth } from '../context/CloudAuthContext';
import { useCloudStore } from '../store/useCloudStore';
import { Adjustments, AiPatch, InpaintMode, MaskContainer, Coord, isStampPatch } from '../utils/adjustments';
import { SubMask } from '../types/masks';
import { geometryAnchor, geometryKey } from '../utils/maskUtils';
import { sameAdjustmentValue } from '../utils/editHistory';
import { debouncedSave, prepareEditorDraftsForBatch } from '../utils/editorAutosave';
import { followPhoto, queuePhotosWrite, readAfterPhotoWrites } from '../utils/photoWriteQueue';
import { beginAiCompletion, dropStepTakenBack, landInAskingStep } from '../utils/savedHistory';
import { replaceStep } from '../utils/rapidroom/replaceStep';
import { waitForLibraryUndo } from '../utils/rapidroom/resultsWait';
import {
  addPendingStroke,
  afterObjectWork,
  dropPendingStrokes,
  duringObjectWork,
  isPendingStroke,
  isStrokeWaiting,
  movePendingStrokes,
  removePendingStroke,
  type ObjectStroke,
} from '../utils/rapidroom/objectStrokes';
import { globalImageCache } from '../utils/ImageLRUCache';
import { Invokes } from '../types/invokes';
import { findStampSource, photoEditorImage, prepareClipMaps, videoKind } from '../store/videoIntegration';
import { editItemLook, getVideo } from '../store/useVideoStore';

const getRejectionMessage = (error: unknown): string => {
  const message = typeof error === 'object' && error !== null && 'message' in error ? error.message : undefined;
  return message ? String(message) : String(error);
};

const unretouched = (adjustments: Adjustments) => ({
  ...adjustments,
  aiPatches: [],
  masks: [],
  lensBlurDepthMap: null,
  relightNormalMap: null,
  fogDepthMap: null,
  motionBlurDepthMap: null,
});

const currentStep = () => {
  const { history, historyIndex } = useEditorStore.getState();
  return history[historyIndex];
};

/** A result that lands while a slider is dragged would split the drag into two steps of Undo. */
const sliderReleased = () =>
  new Promise<void>((resolve) => {
    if (!useEditorStore.getState().isSliderDragging) return resolve();
    const stop = useEditorStore.subscribe((state) => {
      if (state.isSliderDragging) return;
      stop();
      resolve();
    });
  });

/** The edit of a photo that is no longer open. */
const savedAdjustments = async (target: EditTarget) => {
  if (!target.path) return null;
  prepareEditorDraftsForBatch([target.path]);
  debouncedSave.flush();
  const read = () => invoke<{ adjustments: Adjustments | null }>(Invokes.LoadMetadata, { path: target.path });
  return (await readAfterPhotoWrites(target.path, read)).adjustments;
};

/** What the depth command echoes back from the request. */
const DEPTH_SETTINGS = ['minDepth', 'maxDepth', 'minFade', 'maxFade', 'feather'] as const;
type DepthSetting = (typeof DEPTH_SETTINGS)[number];

type Container = MaskContainer | AiPatch;

interface EditTarget {
  /** Null once the photo was deleted. */
  path: string | null;
  itemId: string | null;
}

const editTarget = (): EditTarget | null => {
  const path = useEditorStore.getState().selectedImage?.path;
  const itemId = videoKind() === 'project' ? getVideo().editorItemId : null;
  return path && (itemId || videoKind() !== 'project') ? { path, itemId } : null;
};

const isTargetShown = ({ path, itemId }: EditTarget) => {
  if (itemId) return getVideo().editorItemId === itemId;
  return !!path && photoEditorImage()?.path === path && !isAwaitingRecipe(useEditorStore.getState());
};

const containerKeyOf = (adjustments: Adjustments, subMaskId: string) =>
  adjustments.aiPatches?.some((p) => p.subMasks.some((sm) => sm.id === subMaskId)) ? 'aiPatches' : 'masks';

const updateWhere = <T>(items: Array<T>, matches: (item: T) => boolean, update: (item: T) => T) =>
  items?.some(matches) ? items.map((item) => (matches(item) ? update(item) : item)) : items;

/**
 * A result for something that was undone while the model ran goes into the steps that Redo brings
 * back. While it is still there, the result becomes a step of its own instead.
 */
const landInUndoneSteps = (
  key: 'masks' | 'aiPatches',
  isAsked: (container: Container) => boolean,
  update: (container: Container) => Container,
) => {
  const { adjustments, history, historyIndex, selectedImage } = useEditorStore.getState();
  if (adjustments[key]?.some(isAsked)) return;
  useEditorStore.setState({
    history: history.map((step, index) => {
      if (index <= historyIndex || !step) return step;
      const containers = updateWhere<Container>(step[key], isAsked, update);
      return containers === step[key] ? step : replaceStep(selectedImage?.path, step, { ...step, [key]: containers });
    }),
  });
};

/** Inverted, an empty Foreground mask would select the whole photo. */
const withoutBackgroundMask = (containers: Array<Container>, subMaskId: string): Array<Container> => {
  const isBackground = (sm: SubMask) => sm.id === subMaskId && sm.invert;
  if (!containers?.some((c) => c.subMasks.some(isBackground))) return containers;
  return containers.flatMap((c) => {
    if (!c.subMasks.some(isBackground)) return [c];
    const subMasks = c.subMasks.filter((sm) => !isBackground(sm));
    return subMasks.length > 0 ? [{ ...c, subMasks }] : [];
  });
};

export function useAiMasking() {
  const { setAdjustments } = useEditorActions();
  const setEditor = useEditorStore((state) => state.setEditor);
  const { getToken } = useCloudAuth();
  const registerAiTask = useProcessStore((state) => state.registerAiTask);
  const unregisterAiTask = useProcessStore((state) => state.unregisterAiTask);

  const updateSubMask = useCallback(
    (subMaskId: string, updatedData: Partial<SubMask>) => {
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        masks: prev.masks.map((c: MaskContainer) => ({
          ...c,
          subMasks: c.subMasks.map((sm: SubMask) => (sm.id === subMaskId ? { ...sm, ...updatedData } : sm)),
        })),
        aiPatches: (prev.aiPatches || []).map((p: AiPatch) => ({
          ...p,
          subMasks: p.subMasks.map((sm: SubMask) => (sm.id === subMaskId ? { ...sm, ...updatedData } : sm)),
        })),
      }));
    },
    [setAdjustments],
  );

  const handleCancelAiTask = useCallback(
    async (taskId: string) => {
      try {
        await invoke(Invokes.CancelAiTask, { taskId });
      } catch (e) {
        console.error('Failed to cancel AI task:', e);
      } finally {
        unregisterAiTask(taskId);
      }
    },
    [unregisterAiTask],
  );

  const updateContainers = useCallback(
    async (
      target: EditTarget,
      key: 'masks' | 'aiPatches',
      update: (containers: Array<Container>) => Array<Container>,
      subMaskId?: string,
    ) => {
      const updated = (prev: Adjustments): Adjustments => {
        const containers = update(prev[key]);
        return containers === prev[key] ? prev : { ...prev, [key]: containers };
      };
      if (isTargetShown(target)) {
        // A slider that is being dragged stays one step.
        const isStepDone =
          subMaskId && key === 'masks' && !target.itemId && !useEditorStore.getState().isSliderDragging;
        const before = isStepDone ? beginAiCompletion() : null;
        setAdjustments(updated);
        if (before && subMaskId) landInAskingStep(before, [subMaskId]);
        return;
      }
      if (target.itemId) {
        editItemLook(target.itemId, updated);
        return;
      }
      if (!target.path) return;
      prepareEditorDraftsForBatch([target.path]);
      debouncedSave.flush();
      // In the photo's turn: after its own saves, before later ones, and under its new name after a rename.
      await queuePhotosWrite([target.path], async ([path]) => {
        const { adjustments } = await invoke<{ adjustments: Adjustments | null }>(Invokes.LoadMetadata, { path });
        if (!adjustments?.[key]) throw new Error('The photo was moved elsewhere or reset meanwhile');
        const next = updated(adjustments);
        if (next === adjustments) return;
        globalImageCache.delete(path);
        const name = 'AI: Background completion';
        const result = await invoke<{ failed?: Array<{ error: string }> } | undefined>(
          Invokes.ApplyAdjustmentsToPaths,
          {
            paths: [path],
            adjustments: { [key]: next[key] },
            historyKind: 'edit',
            historyLabel: name,
            historyTitle: name,
          },
        );
        if (result?.failed?.length) throw new Error(result.failed[0].error);
        await reloadAdjustmentsForPaths([path]);
      });
    },
    [setAdjustments],
  );

  const handleStampSource = useCallback(
    async (subMaskId: string, sourceVariant: number = 0) => {
      const target = editTarget();
      if (!target) return;

      const { adjustments } = useEditorStore.getState();
      const patch = adjustments.aiPatches?.find((p: AiPatch) => p.subMasks.some((sm: SubMask) => sm.id === subMaskId));
      if (!patch || !isStampPatch(patch)) return;
      const previous = patch.subMasks.find((sm: SubMask) => sm.id === subMaskId)?.parameters;
      if (!sourceVariant && previous?.sourceX !== undefined && previous?.sourceY !== undefined) return;

      registerAiTask(patch.id, 'stamp');
      const unfollow = followPhoto(target);

      try {
        const picked = await findStampSource(patch, sourceVariant);
        await waitForLibraryUndo(target.path);
        const keepsSource = (sm: SubMask) =>
          sm.id === subMaskId &&
          sm.parameters?.sourceX === previous?.sourceX &&
          sm.parameters?.sourceY === previous?.sourceY;
        // Without a source the spot changes nothing, so it also goes to a photo that is no longer open.
        await updateContainers(target, 'aiPatches', (patches) =>
          updateWhere(
            patches,
            (p) => p.id === patch.id && p.subMasks.some(keepsSource),
            (p) => ({
              ...p,
              subMasks: updateWhere(p.subMasks, keepsSource, (sm) => ({
                ...sm,
                parameters: { ...sm.parameters, sourceX: picked.x, sourceY: picked.y, sourceVariant },
              })),
            }),
          ),
        );
      } catch (err: unknown) {
        if (!String(err).includes('cancelled')) {
          toast.error(`Patch Generation Failed: ${getRejectionMessage(err)}`);
        }
      } finally {
        unfollow();
        unregisterAiTask(patch.id);
      }
    },
    [updateContainers, registerAiTask, unregisterAiTask],
  );

  const handleGenerativeReplace = useCallback(
    async (patchId: string, prompt: string, mode: InpaintMode) => {
      const token = await getToken();
      const target = editTarget();
      if (!target) return;

      const { adjustments } = useEditorStore.getState();
      const patch: AiPatch | undefined = adjustments.aiPatches?.find((p: AiPatch) => p.id === patchId);
      if (!patch) return;

      const patchDefinition = { ...patch, prompt };

      registerAiTask(patchId, 'inpaint');
      const unfollow = followPhoto(target);

      try {
        const newPatchDataJson = await invoke<string>(Invokes.InvokeGenerativeReplaseWithMaskDef, {
          currentAdjustments: adjustments,
          patchDefinition: patchDefinition,
          path: target.path,
          mode,
          token: token || null,
          taskId: patchId,
        });
        await waitForLibraryUndo(target.path);

        const name = mode !== 'generative' ? 'Inpaint' : prompt.trim();
        const result = { patchData: JSON.parse(newPatchDataJson), ...(name && { name }) };
        if (isTargetShown(target)) {
          setEditor({ activeAiPatchContainerId: null, activeAiSubMaskId: null });
          landInUndoneSteps(
            'aiPatches',
            (p) => p.id === patchId,
            // A step with another patch of this name, such as an earlier result, keeps it.
            (p) => (sameAdjustmentValue(p, patch) ? { ...p, ...result } : p),
          );
        }
        await updateContainers(target, 'aiPatches', (patches) =>
          updateWhere(
            patches,
            (p) => p.id === patchId,
            (p) => ({ ...p, ...result }),
          ),
        );
        if (mode === 'generative') {
          useCloudStore.getState().fetchUsage();
        }
      } catch (err: unknown) {
        if (!String(err).includes('cancelled')) {
          toast.error(`AI Replace Failed: ${err}`);
        }
      } finally {
        unfollow();
        unregisterAiTask(patchId);
      }
    },
    [updateContainers, getToken, registerAiTask, unregisterAiTask, setEditor],
  );

  const handleDeleteMaskContainer = useCallback(
    (containerId: string) => {
      const { activeMaskContainerId } = useEditorStore.getState();
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        masks: (prev.masks || []).filter((c) => c.id !== containerId),
      }));
      if (activeMaskContainerId === containerId) {
        setEditor({ activeMaskContainerId: null, activeMaskId: null });
      }
    },
    [setAdjustments, setEditor],
  );

  const handleDeleteAiPatch = useCallback(
    (patchId: string) => {
      const { activeAiPatchContainerId } = useEditorStore.getState();
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        aiPatches: (prev.aiPatches || []).filter((p) => p.id !== patchId),
      }));
      if (activeAiPatchContainerId === patchId) {
        setEditor({ activeAiPatchContainerId: null, activeAiSubMaskId: null });
      }
    },
    [setAdjustments, setEditor],
  );

  const handleToggleAiPatchVisibility = useCallback(
    (patchId: string) => {
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        aiPatches: (prev.aiPatches || []).map((p: AiPatch) => (p.id === patchId ? { ...p, visible: !p.visible } : p)),
      }));
    },
    [setAdjustments],
  );

  const generateMask = async (
    subMaskId: string,
    type: string,
    label: string,
    command: string,
    args: Record<string, unknown> = {},
    isCurrent: (subMask: SubMask) => boolean = () => true,
    ownStep?: { target: EditTarget; adjustments: Adjustments },
  ) => {
    const target = ownStep?.target ?? editTarget();
    if (!target) return;
    const { adjustments: shown, patchesSentToBackend } = useEditorStore.getState();
    const adjustments = ownStep?.adjustments ?? shown;
    registerAiTask(subMaskId, type);
    const unfollow = followPhoto(target);

    try {
      const { noResult, ...result } = await invoke<Record<string, unknown>>(command, {
        jsAdjustments: unretouched(adjustments),
        path: target.path,
        flipHorizontal: adjustments.flipHorizontal,
        flipVertical: adjustments.flipVertical,
        orientationSteps: adjustments.orientationSteps,
        rotation: adjustments.rotation,
        taskId: subMaskId,
        ...args,
      });
      if (ownStep) await sliderReleased();
      await waitForLibraryUndo(target.path);

      if (noResult && type === 'foreground') {
        let isRemoved = false;
        // The new mask is a step of its own first, so that both go together.
        if (isTargetShown(target)) debouncedSetHistory.flush();
        await updateContainers(target, 'masks', (containers) => {
          const kept = withoutBackgroundMask(containers, subMaskId);
          isRemoved = kept !== containers;
          return kept;
        });
        if (isRemoved) {
          if (isTargetShown(target)) {
            if (!target.itemId) dropStepTakenBack();
            setEditor(({ activeMaskId, activeMaskContainerId, adjustments: { masks } }) => ({
              activeMaskId: activeMaskId === subMaskId ? null : activeMaskId,
              activeMaskContainerId: masks.some((c) => c.id === activeMaskContainerId) ? activeMaskContainerId : null,
            }));
          }
          toast.error(`Background Mask Failed: ${noResult}`);
          return;
        }
      }

      let isApplied = false;
      const matches = (sm: SubMask) => sm.id === subMaskId && isCurrent(sm);
      const withResult = (sm: SubMask): SubMask => {
        isApplied = true;
        const parameters = { ...sm.parameters, ...result, anchor: geometryAnchor(adjustments) };
        // Undone meanwhile: Redo must not bring back the empty mask inverted. NO_BITMAP in masks/ai.rs.
        if (noResult && type === 'foreground' && sm.invert) parameters.maskDataBase64 = 'data:,';
        // The strokes belong to the mask that this result replaces.
        if (type === 'subject' && !result.strokes) delete parameters.strokes;
        // A range that was changed while the model ran wins over the one that the result repeats.
        if (type === 'depth')
          for (const key of DEPTH_SETTINGS) parameters[key] = sm.parameters?.[key] ?? parameters[key];
        return { ...sm, parameters };
      };
      patchesSentToBackend.delete(subMaskId);
      const key = containerKeyOf(adjustments, subMaskId);
      if (isTargetShown(target)) {
        const holds = (c: Container) => c.subMasks.some((sm) => sm.id === subMaskId);
        const asked = adjustments[key]?.find(holds)?.subMasks.find((sm: SubMask) => sm.id === subMaskId);
        landInUndoneSteps(key, holds, (c) => ({
          ...c,
          subMasks: updateWhere(
            c.subMasks,
            (sm) => matches(sm) && sameAdjustmentValue(sm.parameters, asked?.parameters),
            withResult,
          ),
        }));
      }
      if (ownStep && isTargetShown(target)) debouncedSetHistory.flush();
      const stepBefore = currentStep();
      await updateContainers(
        target,
        key,
        (containers) =>
          updateWhere(
            containers,
            (c) => c.subMasks.some(matches),
            (c) => ({ ...c, subMasks: updateWhere(c.subMasks, matches, withResult) }),
          ),
        // A stroke is a step of its own, also right after the selection that it corrects.
        ownStep ? undefined : subMaskId,
      );
      if (type === 'subject' && isTargetShown(target)) {
        if (ownStep || isStrokeWaiting(target.path, subMaskId)) debouncedSetHistory.flush();
        movePendingStrokes(stepBefore, currentStep(), target.path, subMaskId);
      }
      if (type === 'depth' && isTargetShown(target)) prepareClipMaps('depth');
      if (noResult && isApplied) toast.error(`${label} Failed: ${noResult}`);
    } catch (error) {
      if (!String(error).includes('cancelled')) {
        toast.error(`${label} Failed: ${error}`);
      }
    } finally {
      unfollow();
      unregisterAiTask(subMaskId);
    }
  };

  const handleGenerateAiMask = (subMaskId: string, startPoint: Coord, endPoint: Coord) => {
    const path = editTarget()?.path;
    if (path) dropPendingStrokes(path, subMaskId);
    return duringObjectWork(
      generateMask(subMaskId, 'subject', 'AI Mask', Invokes.GenerateAiSubjectMask, {
        startPoint: [startPoint.x, startPoint.y],
        endPoint: [endPoint.x, endPoint.y],
        skipRefinement: containerKeyOf(useEditorStore.getState().adjustments, subMaskId) === 'aiPatches',
      }),
    );
  };

  const handleCorrectObjectMask = async (subMaskId: string, stroke: ObjectStroke) => {
    const target = editTarget();
    if (!target) return;
    debouncedSetHistory.flush();
    const taskId = addPendingStroke(subMaskId, stroke, target, currentStep());
    const painted = useEditorStore.getState().adjustments;
    const unfollow = followPhoto(target);
    try {
      await afterObjectWork(async () => {
        if (!isPendingStroke(taskId)) return;
        const latest = isTargetShown(target) ? useEditorStore.getState().adjustments : await savedAdjustments(target);
        // The stroke's points are positions in the photo as it was turned and corrected then.
        const adjustments =
          latest && geometryKey(latest) !== geometryKey(painted)
            ? ({ ...latest, ...geometryAnchor(painted) } as Adjustments)
            : latest;
        const subMask = adjustments?.masks
          ?.flatMap((c: MaskContainer) => c.subMasks)
          .find((sm: SubMask) => sm.id === subMaskId);
        if (!adjustments || !subMask) return;
        const mask = subMask.parameters?.maskDataBase64 ?? null;
        await generateMask(
          subMaskId,
          'subject',
          'AI Mask',
          Invokes.CorrectAiObjectMask,
          { subMask, stroke, taskId },
          // Undone, or selected anew: the answer is about a mask that is gone.
          (sm) => isPendingStroke(taskId) && (sm.parameters?.maskDataBase64 ?? null) === mask,
          { target, adjustments },
        );
      });
    } catch (error) {
      toast.error(`AI Mask Failed: ${error}`);
    } finally {
      unfollow();
      removePendingStroke(taskId);
    }
  };

  const handleGenerateAiDepthMask = (subMaskId: string, parameters: Partial<Record<DepthSetting, number>>) =>
    generateMask(subMaskId, 'depth', 'AI Depth Mask', 'generate_ai_depth_mask', {
      minDepth: parameters.minDepth ?? 20,
      maxDepth: parameters.maxDepth ?? 100,
      minFade: parameters.minFade ?? 15,
      maxFade: parameters.maxFade ?? 15,
      feather: parameters.feather ?? 10,
    });

  const handleGenerateAiForegroundMask = (subMaskId: string) =>
    generateMask(subMaskId, 'foreground', 'AI Foreground Mask', Invokes.GenerateAiForegroundMask);

  const handleGenerateAiSkyMask = (subMaskId: string) =>
    generateMask(subMaskId, 'sky', 'AI Sky Mask', Invokes.GenerateAiSkyMask);

  const handleGenerateAiTextMask = async (subMaskId: string, prompt: string) => {
    if (!prompt.trim()) return;
    await generateMask(subMaskId, 'text', 'AI Text Mask', Invokes.GenerateAiTextMask, { prompt: prompt.trim() });
  };

  const handleGenerateAiFaceMask = async (subMaskId: string, parts: Array<string>) => {
    if (parts.length === 0) return;
    await generateMask(
      subMaskId,
      'face',
      'AI Face Mask',
      Invokes.GenerateAiFaceMask,
      { parts },
      (sm) => sm.parameters?.parts?.join() === parts.join(),
    );
  };

  useEffect(() => {
    const { activeMaskId, activeAiSubMaskId, adjustments, selectedImage } = useEditorStore.getState();
    const activeSubMask =
      adjustments?.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === activeMaskId) ||
      adjustments?.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === activeAiSubMaskId);

    if (activeSubMask?.type === 'ai-subject' && selectedImage?.path) {
      invoke('precompute_ai_subject_mask', {
        jsAdjustments: unretouched(adjustments),
        path: selectedImage.path,
      }).catch((err) => console.error('Failed to precompute AI subject mask:', err));
    }
  }, [
    useEditorStore.getState().activeMaskId,
    useEditorStore.getState().activeAiSubMaskId,
    useEditorStore.getState().selectedImage?.path,
  ]);

  return {
    updateSubMask,
    handleGenerativeReplace,
    handleStampSource,
    handleDeleteMaskContainer,
    handleDeleteAiPatch,
    handleToggleAiPatchVisibility,
    handleGenerateAiMask,
    handleCorrectObjectMask,
    handleGenerateAiDepthMask,
    handleGenerateAiForegroundMask,
    handleGenerateAiSkyMask,
    handleGenerateAiTextMask,
    handleGenerateAiFaceMask,
    handleCancelAiTask,
  };
}
