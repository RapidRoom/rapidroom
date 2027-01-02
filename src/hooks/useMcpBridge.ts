import { createResetAdjustmentsWithLensDefaults } from '../utils/rawLensDefaults';
import { adoptVirtualCopy } from '../utils/adoptVirtualCopy';
import { assessEdit } from '../utils/editAssessment';
import { getReferenceLabel } from '../utils/referenceView';
import { afterPendingLibraryMetadataWrites } from '../utils/libraryMetadataWrites';
import {
  listMcpPresets,
  resolveMcpPreset,
  presetCatalogSelector,
  saveMcpPresetFromEdit,
  type McpPresetFromEditOptions,
} from '../utils/mcpPresets';
import {
  appliedMcpStyle,
  applyMcpStyleToImages,
  copyMcpStyles,
  listMcpStyles,
  type McpStyleOptions,
} from '../utils/rapidroom/mcpStyles';
import { setAssistantValues } from '../utils/rapidroom/assistantValues';
import type { GivenValues } from '../utils/rapidroom/valueSteps';
import type { Preset } from '../types/editor';
import { usePresetCatalog } from '../store/usePresetCatalog';
import {
  preparePresetApplication,
  commitPresetApplication,
  prepareStyleRemoval,
  activeStyleStack,
} from '../utils/presetApplication';
import { clearPresetHoverPreview } from '../utils/presetHoverPreview';
import {
  hashPresetAdjustments,
  useAppliedPresetStore,
  loadAppliedPreset,
  rememberStyleSnapshot,
  waitForAppliedPresetWrites,
} from '../utils/appliedPreset';
import { toast } from 'react-toastify';
import { isPathInCardRoot } from '../utils/cardMode';
import { describeHistoryChange, sameAdjustmentValue } from '../utils/editHistory';
import { formatShutterSpeed } from '../utils/shootingInfo';
import { useUIStore } from '../store/useUIStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { readMcpControl, type McpControlStatus } from '../utils/mcpControl';
import { useEditorStore } from '../store/useEditorStore';
import type { HistogramData } from '../types/editor';
import { debouncedSetHistory } from './useEditorActions';
import {
  DEFAULT_PARAMETRIC_CURVE,
  buildParametricCurves,
  normalizeLoadedAdjustments,
  type Adjustments,
} from '../utils/adjustments';
import { composeParametricCurves } from '../utils/presetAmount';

interface McpCommand {
  requestId: string;
  generation: number;
  kind:
    | 'adopt-virtual-copy'
    | 'create-virtual-copy'
    | 'set-image-metadata'
    | 'assess-edits'
    | 'open-reference-view'
    | 'request-delete-image'
    | 'list-presets'
    | 'save-preset-from-edit'
    | 'apply-preset'
    | 'list-applied-styles'
    | 'remove-style'
    | 'set-style-amount'
    | 'apply-style-to-images'
    | 'copy-styles'
    | 'select-image'
    | 'get-histogram'
    | 'apply-adjustments'
    | 'reset-adjustments'
    | 'undo'
    | 'redo'
    | 'history-list'
    | 'history-state'
    | 'revision-state'
    | 'editor-context'
    | 'library-scope';
  path: string;
  adjustments?: Adjustments;
  baseAdjustments?: Adjustments;
  historyIndex?: number;
  options?: McpStyleOptions & Partial<McpPresetFromEditOptions>;
  imagePaths?: string[];
  changes?: GivenValues;
  referencePath?: string;
  sourceEditRevision?: string;
  originalExpectedRevision?: string;
  label?: string;
  deleteCopyAfterAdoption?: boolean;
}

interface McpStateResponse {
  imagePath: string;
  adjustments: Adjustments;
  editRevision: string;
  isSelected: boolean;
  validationError: string | null;
}

interface McpHistogramResponse {
  imagePath: string;
  histogram: HistogramData;
  channelCount: number;
  isSelected: boolean;
}

function isHistogramData(value: unknown): value is HistogramData {
  if (!value || typeof value !== 'object') return false;
  const candidate = value as Record<string, unknown>;
  return ['red', 'green', 'blue', 'luma'].every((channel) => {
    const data = candidate[channel];
    return Array.isArray(data) && data.length === 256 && data.every((entry) => typeof entry === 'number');
  });
}

const wait = (durationMs: number) => new Promise<void>((resolve) => setTimeout(resolve, durationMs));

// 40 s at 250 ms. The backend waits 60 s, so a slow UI reports its own timeout.
const POLL_INTERVAL_MS = 250;
const POLL_ATTEMPTS = 160;

async function waitForImage(path: string): Promise<void> {
  for (let attempt = 0; attempt < POLL_ATTEMPTS; attempt += 1) {
    const selectedImage = useEditorStore.getState().selectedImage;
    if (selectedImage?.path === path && selectedImage.isReady) return;
    await wait(POLL_INTERVAL_MS);
  }
  throw new Error(`RapidRAW did not finish loading ${path}`);
}

async function waitForHistogram(path: string): Promise<HistogramData> {
  for (let attempt = 0; attempt < POLL_ATTEMPTS; attempt += 1) {
    const editor = useEditorStore.getState();
    const histogram = editor.histogram as unknown;
    if (editor.selectedImage?.path === path && editor.selectedImage.isReady && isHistogramData(histogram)) {
      return histogram;
    }
    await wait(POLL_INTERVAL_MS);
  }
  throw new Error(`RapidRAW did not finish calculating the histogram for ${path}`);
}

async function waitForAdjustmentRender(
  path: string,
  previousRenderVersion: number,
  expected: Adjustments,
): Promise<boolean> {
  const expectedKey = JSON.stringify(expected);
  for (let attempt = 0; attempt < POLL_ATTEMPTS; attempt += 1) {
    const editor = useEditorStore.getState();
    if (editor.selectedImage?.path !== path) {
      throw new Error('Active image changed while waiting for the MCP edit preview');
    }
    const rendered = editor.lastRenderedAdjustments;
    if (
      editor.selectedImage?.path === path &&
      editor.selectedImage.isReady &&
      !editor.previewShowsInfluence &&
      editor.previewRenderVersion > previousRenderVersion &&
      rendered !== null &&
      (rendered === expected || JSON.stringify(rendered) === expectedKey)
    ) {
      return true;
    }
    await wait(POLL_INTERVAL_MS);
  }
  // The edit is applied and in the history either way; only the preview is late.
  return false;
}

// Applies an MCP edit as one undoable step, after any pending GUI history push,
// so an older queued snapshot cannot land on top of it. Returns whether a new
// preview was rendered for it; ongoing user gestures remain a live-test case.
async function applyEdit(
  path: string,
  nextAdjustments: Adjustments,
  baseAdjustments?: Adjustments,
  label?: string,
  forceHistory = false,
): Promise<boolean> {
  debouncedSetHistory.flush();
  const editor = useEditorStore.getState();
  if (
    baseAdjustments &&
    (editor.selectedImage?.path !== path ||
      !editor.selectedImage.isReady ||
      !sameAdjustmentValue(baseAdjustments, editor.adjustments))
  )
    throw new Error('Active image or edit changed in the meantime; read the current revision and retry');
  const pixelsChanged = !sameAdjustmentValue(nextAdjustments, editor.adjustments);
  if (!forceHistory && !pixelsChanged) return true;
  const previousRenderVersion = editor.previewRenderVersion;
  editor.setEditor({ adjustments: nextAdjustments });
  const details = describeHistoryChange(editor.adjustments, nextAdjustments, 'assistant');
  if (label) {
    details.label = label;
    details.display = undefined;
  }
  editor.pushHistory(nextAdjustments, details);
  toast.info(details.label, { autoClose: 2500 });
  return pixelsChanged ? waitForAdjustmentRender(path, previousRenderVersion, nextAdjustments) : true;
}

async function syncState(path: string, generation: number): Promise<McpStateResponse> {
  const editor = useEditorStore.getState();
  if (editor.selectedImage?.path !== path || !editor.selectedImage.isReady) {
    throw new Error('Active image changed before the MCP command completed');
  }
  return invoke<McpStateResponse>('sync_editor_state', { path, adjustments: editor.adjustments, generation });
}

function normalizeMcpAdjustments(adjustments: Adjustments, current: Adjustments): Adjustments {
  const normalized = normalizeLoadedAdjustments({
    ...adjustments,
    nestedLookCurves: adjustments.nestedLookCurves ?? current.nestedLookCurves,
    importedLightroomCurves: adjustments.importedLightroomCurves ?? current.importedLightroomCurves,
  });
  if (normalized.curveMode === 'parametric' && normalized.parametricCurve && !normalized.importedLightroomCurves) {
    return { ...normalized, curves: buildParametricCurves(normalized.parametricCurve) };
  }
  if (normalized.curveMode === 'parametric' && normalized.parametricCurve) {
    // Lightroom import can bake a nested profile-look curve into `curves`
    // while keeping the editable outer curve in `pointCurves`. Recompose when
    // an editable input or an explicit MCP `curves` value changed; unrelated
    // MCP edits must retain that imported baked result.
    const editableInputsUnchanged =
      current.curveMode === normalized.curveMode &&
      JSON.stringify(current.parametricCurve) === JSON.stringify(normalized.parametricCurve) &&
      JSON.stringify(current.nestedLookCurves ?? []) === JSON.stringify(normalized.nestedLookCurves ?? []) &&
      JSON.stringify(current.pointCurves ?? current.curves) ===
        JSON.stringify(normalized.pointCurves ?? normalized.curves);
    const explicitCurvesEdit =
      adjustments.curves !== undefined && JSON.stringify(adjustments.curves) !== JSON.stringify(current.curves);
    const pointCurves =
      explicitCurvesEdit && editableInputsUnchanged ? normalized.curves : normalized.pointCurves || normalized.curves;
    return {
      ...normalized,
      pointCurves,
      curves:
        editableInputsUnchanged && !explicitCurvesEdit
          ? current.curves
          : composeParametricCurves(normalized.parametricCurve, pointCurves, normalized.nestedLookCurves, true),
    };
  }
  if (normalized.curveMode !== 'parametric' && normalized.pointCurves && !normalized.importedLightroomCurves) {
    return { ...normalized, curves: normalized.pointCurves };
  }
  if (normalized.curveMode !== 'parametric' && normalized.pointCurves) {
    const pointInputsUnchanged =
      current.curveMode === normalized.curveMode &&
      JSON.stringify(current.nestedLookCurves ?? []) === JSON.stringify(normalized.nestedLookCurves ?? []) &&
      JSON.stringify(current.pointCurves ?? current.curves) === JSON.stringify(normalized.pointCurves);
    const explicitCurvesEdit =
      adjustments.curves !== undefined && JSON.stringify(adjustments.curves) !== JSON.stringify(current.curves);
    const pointCurves = explicitCurvesEdit && pointInputsUnchanged ? normalized.curves : normalized.pointCurves;
    return {
      ...normalized,
      pointCurves,
      curves:
        pointInputsUnchanged && !explicitCurvesEdit
          ? current.curves
          : composeParametricCurves(DEFAULT_PARAMETRIC_CURVE, pointCurves, normalized.nestedLookCurves, true),
    };
  }
  return normalized;
}

interface McpWorkflowActions {
  requestDeletePaths?: (paths: string[], assistantRequest?: boolean) => void;
  refreshImageList?: () => Promise<void>;
}

export function useMcpBridge(
  handleImageSelect: (path: string, openInEditor?: boolean) => Promise<void>,
  workflow: McpWorkflowActions = {},
) {
  const workflowRef = useRef(workflow);
  workflowRef.current = workflow;
  const selectedImage = useEditorStore((state) => state.selectedImage);
  const [control, setControl] = useState<McpControlStatus | null>(null);
  const enabled = control?.enabled === true;
  const generation = control?.generation;
  const available = control?.available === true;
  const selectImageRef = useRef(handleImageSelect);
  useEffect(() => {
    selectImageRef.current = handleImageSelect;
  }, [handleImageSelect]);

  useEffect(() => {
    let active = true;
    let receivedChange = false;
    const subscription = listen<McpControlStatus>('mcp-control-changed', ({ payload }) => {
      receivedChange = true;
      if (active) setControl(payload);
    });
    void subscription
      .then(readMcpControl)
      .then((status) => {
        if (active && !receivedChange) setControl(status);
      })
      .catch(() => undefined);
    return () => {
      active = false;
      void subscription.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, []);

  useEffect(() => {
    if (!enabled) return;
    if (!selectedImage?.path || !selectedImage.isReady) {
      invoke('clear_editor_session', { generation }).catch((error) =>
        console.warn('Failed to clear the MCP editor session:', error),
      );
      return;
    }

    const { path } = selectedImage;
    let isSending = false;
    let isOutdated = false;
    // One at a time, then the newest: each holds the whole edit, with the pixels of its generated patches.
    const sync = () => {
      if (isSending) {
        isOutdated = true;
        return;
      }
      isSending = true;
      isOutdated = false;
      void invoke('sync_editor_state', {
        path,
        adjustments: useEditorStore.getState().adjustments,
        generation,
      })
        .catch((error) => console.warn('Failed to mirror editor state for MCP:', error))
        .then(() => {
          isSending = false;
          if (isOutdated) sync();
        });
    };
    sync();
    // Not a hook value: this runs in App, which would render the whole window again at every slider step.
    const unsubscribe = useEditorStore.subscribe((state, previous) => {
      const image = state.selectedImage;
      if (image?.path !== path || !image.isReady) isOutdated = false;
      else if (state.adjustments !== previous.adjustments) sync();
    });
    return () => {
      unsubscribe();
      isOutdated = false;
    };
  }, [enabled, generation, selectedImage?.path, selectedImage?.isReady]);

  useEffect(() => {
    if (!available) return;
    let active = true;
    const unlistenPromise = listen<McpCommand>('mcp-command', async (event) => {
      if (!active) return;
      const command = event.payload;
      let renderPending = false;

      try {
        const assertCurrentDraft = () => {
          const current = useEditorStore.getState();
          if (
            !current.selectedImage?.isReady ||
            current.selectedImage.path !== command.path ||
            !sameAdjustmentValue(command.baseAdjustments, current.adjustments)
          )
            throw new Error('Active image or edit changed; read the current revision and retry');
          return current;
        };
        if (command.kind === 'library-scope') {
          const path = useLibraryStore.getState().currentFolderPath;
          await invoke('ui_response', {
            requestId: command.requestId,
            response: { path: path?.startsWith('Album: ') ? null : path },
            error: null,
          });
          return;
        }
        if (command.kind === 'adopt-virtual-copy') {
          const response = await adoptVirtualCopy(command, {
            open: (path, editor) => selectImageRef.current(path, editor),
            waitForImage,
            sync: (path) => syncState(path, command.generation),
            apply: applyEdit,
            requestDeletePaths: workflowRef.current.requestDeletePaths,
          });
          await invoke('ui_response', { requestId: command.requestId, response, error: null });
          return;
        }
        if (command.kind === 'set-image-metadata') {
          await new Promise<void>((resolve) => afterPendingLibraryMetadataWrites(resolve));
          const check = (paths: string[]) => {
            if (command.path) assertCurrentDraft();
            else if (paths.includes(useEditorStore.getState().selectedImage?.path ?? ''))
              throw new Error('An affected image became active; read its revision and retry');
            const readOnly = paths.some((path) =>
              isPathInCardRoot(path.split('?vc=')[0], useLibraryStore.getState().cardBrowseRoot),
            );
            if (readOnly) throw new Error('Card mode is read-only');
          };
          check(command.imagePaths ?? []);
          let refreshPending = false;
          let paths: string[];
          try {
            paths = await setAssistantValues(command.imagePaths ?? [], command.changes ?? {}, check);
          } catch (error) {
            // Some of the photos can have the new values.
            await Promise.resolve(workflowRef.current.refreshImageList?.()).catch(() => {});
            throw error;
          }
          try {
            await workflowRef.current.refreshImageList?.();
          } catch {
            refreshPending = true;
          }
          await invoke('ui_response', {
            requestId: command.requestId,
            response: { imagePaths: paths, changes: command.changes, metadataUpdated: true, refreshPending },
            error: null,
          });
          return;
        }
        if (
          ['create-virtual-copy', 'assess-edits', 'open-reference-view', 'request-delete-image'].includes(command.kind)
        ) {
          const current = assertCurrentDraft();
          const readOnly = isPathInCardRoot(command.path.split('?vc=')[0], useLibraryStore.getState().cardBrowseRoot);
          if (readOnly && ['create-virtual-copy', 'request-delete-image'].includes(command.kind))
            throw new Error('Card mode is read-only');
          if (command.kind === 'assess-edits') {
            const state = await syncState(command.path, command.generation);
            assertCurrentDraft();
            await invoke('ui_response', {
              requestId: command.requestId,
              response: {
                imagePath: command.path,
                editRevision: state.editRevision,
                assessment: assessEdit(current.adjustments, current.selectedImage!, current.history.length),
              },
              error: null,
            });
          } else if (command.kind === 'create-virtual-copy') {
            // The copy gets the list of Styles from the file.
            await waitForAppliedPresetWrites(command.path);
            const imagePath = await invoke<string>('create_mcp_virtual_copy', {
              path: command.path,
              adjustments: current.adjustments,
              baseline: current.adjustments,
            });
            let refreshPending = false;
            try {
              await workflowRef.current.refreshImageList?.();
            } catch {
              refreshPending = true;
            }
            toast.info('Created an AI edit virtual copy. The original is preserved.', { autoClose: 3500 });
            await invoke('ui_response', {
              requestId: command.requestId,
              response: {
                imagePath,
                sourceImagePath: command.path,
                sourceEditRevision: command.sourceEditRevision,
                virtualCopy: imagePath.split('?vc=').at(-1),
                label: 'AI edit',
                isSelected: false,
                refreshPending,
              },
              error: null,
            });
          } else if (command.kind === 'open-reference-view') {
            if (!command.referencePath || command.referencePath === command.path)
              throw new Error('Choose a separate reference image');
            current.dispatchReferenceView({
              type: 'set-reference',
              image: { path: command.referencePath, label: getReferenceLabel(command.referencePath) },
            });
            current.dispatchReferenceView({ type: 'toggle-wipe' });
            await invoke('ui_response', {
              requestId: command.requestId,
              response: { imagePath: command.path, referencePath: command.referencePath, mode: 'wipe' },
              error: null,
            });
          } else {
            const requestDelete = workflowRef.current.requestDeletePaths;
            if (!requestDelete) throw new Error('The app deletion confirmation flow is unavailable');
            if (useUIStore.getState().confirmModalState.isOpen)
              throw new Error('Finish the current confirmation dialog before requesting deletion');
            requestDelete([command.path], true);
            await invoke('ui_response', {
              requestId: command.requestId,
              response: {
                imagePath: command.path,
                confirmationPending: true,
                includesVirtualCopies: !command.path.includes('?vc='),
              },
              error: null,
            });
          }
          return;
        }
        if (command.kind === 'list-presets') {
          const response = await listMcpPresets(command.options ?? {});
          await invoke('ui_response', { requestId: command.requestId, response, error: null });
          return;
        }
        if (command.kind === 'save-preset-from-edit') {
          assertCurrentDraft();
          if (!command.options?.name || !command.options.expectedRevision)
            throw new Error('Preset options are missing');
          const response = await saveMcpPresetFromEdit(command.path, {
            ...command.options,
            name: command.options.name,
            expectedRevision: command.options.expectedRevision,
          });
          await invoke('ui_response', { requestId: command.requestId, response, error: null });
          return;
        }
        if (command.kind === 'list-applied-styles') {
          const editor = useEditorStore.getState();
          const isOpen = editor.selectedImage?.path === command.path;
          if (isOpen && !editor.selectedImage?.isReady) throw new Error('The photo is still opening; retry');
          const styles = await listMcpStyles(command.path);
          if (
            isOpen &&
            (useEditorStore.getState().adjustments !== editor.adjustments ||
              useEditorStore.getState().selectedImage !== editor.selectedImage)
          )
            throw new Error('Image changed during Style read; retry');
          const state = isOpen ? await syncState(command.path, command.generation) : null;
          await invoke('ui_response', {
            requestId: command.requestId,
            response: {
              imagePath: command.path,
              ...(state && { editRevision: state.editRevision }),
              styles,
              limit: 3,
            },
            error: null,
          });
          return;
        }
        if (command.kind === 'apply-style-to-images' || command.kind === 'copy-styles') {
          const paths = command.imagePaths ?? [];
          debouncedSetHistory.flush();
          if (command.path) assertCurrentDraft();
          else if (paths.includes(useEditorStore.getState().selectedImage?.path ?? ''))
            throw new Error('An affected image became active; read its revision and retry');
          clearPresetHoverPreview();
          const response =
            command.kind === 'copy-styles'
              ? await copyMcpStyles(command.options?.sourceImagePath ?? '', paths, (next, label) => {
                  void applyEdit(command.path, next, undefined, label, true);
                })
              : await applyMcpStyleToImages(paths, command.options ?? {});
          const { selectedImage: shown } = useEditorStore.getState();
          const isOpen = !!command.path && shown?.path === command.path && shown.isReady;
          const state = isOpen ? await syncState(command.path, command.generation) : null;
          await invoke('ui_response', {
            requestId: command.requestId,
            response: { ...response, ...(state && { editRevision: state.editRevision }) },
            error: null,
          });
          return;
        }
        if (['apply-preset', 'remove-style', 'set-style-amount'].includes(command.kind)) {
          debouncedSetHistory.flush();
          const before = useEditorStore.getState();
          if (
            before.selectedImage?.path !== command.path ||
            !before.selectedImage.isReady ||
            !sameAdjustmentValue(command.baseAdjustments, before.adjustments)
          )
            throw new Error('Active image or edit changed before preset lookup; read the current revision and retry');
          await loadAppliedPreset(command.path);
          let selected: Awaited<ReturnType<typeof resolveMcpPreset>> | null = null;
          let applied: Preset | null = null;
          if (command.kind !== 'apply-preset') applied = await appliedMcpStyle(command.options?.presetId);
          else selected = await resolveMcpPreset(command.options ?? {});
          if (
            useEditorStore.getState().adjustments !== before.adjustments ||
            useEditorStore.getState().selectedImage !== before.selectedImage
          )
            throw new Error('Active image or edit changed during preset lookup; retry');
          const plan =
            command.kind === 'remove-style'
              ? prepareStyleRemoval(applied!.id)
              : preparePresetApplication(applied ?? selected!.preset, command.options?.amount ?? 100);
          await invoke('validate_mcp_adjustments', {
            adjustments: plan.application.result,
            baseline: before.adjustments,
          });
          if (!plan.isCurrent() || (selected && usePresetCatalog.getState().presets !== selected.snapshot))
            throw new Error(
              'Active image, edit, or preset catalog changed during validation; read the current revision and retry',
            );
          clearPresetHoverPreview();
          let rendered = Promise.resolve(true);
          commitPresetApplication(plan, (next) => {
            rendered = applyEdit(
              command.path,
              next,
              before.adjustments,
              command.label ?? `AI: ${plan.application.label}`,
              !!plan.application.stackChanged,
            );
          });
          renderPending = !(await rendered);
          const response = await syncState(command.path, command.generation);
          const changedKeys = Object.keys(plan.application.result).filter(
            (key) => !sameAdjustmentValue(before.adjustments[key], plan.application.result[key]),
          );
          await invoke('ui_response', {
            requestId: command.requestId,
            response: {
              imagePath: response.imagePath,
              editRevision: response.editRevision,
              changedKeys,
              renderPending,
              removed: command.kind === 'remove-style',
              styleCount: activeStyleStack()?.entries.length ?? 0,
              [command.kind === 'remove-style' ? 'removedStyle' : 'appliedPreset']: {
                id: selected?.id ?? command.options?.presetId,
                name: plan.application.preset.name,
                groupId: selected?.groupId ?? null,
                amount: plan.application.amount,
              },
            },
            error: null,
          });
          return;
        }
        if (command.kind === 'select-image') {
          await selectImageRef.current(command.path, true);
          await waitForImage(command.path);
        } else if (command.kind === 'revision-state') {
          const current = useEditorStore.getState();
          if (current.selectedImage?.path !== command.path || !current.selectedImage.isReady) {
            throw new Error('Active image changed before the MCP revision read');
          }
          const state = await invoke<McpStateResponse>('sync_editor_state', {
            path: command.path,
            adjustments: current.adjustments,
            generation: command.generation,
          });
          const actor = sameAdjustmentValue(current.adjustments, current.history[current.historyIndex])
            ? (current.historyDetails[current.historyIndex]?.actor ?? 'user')
            : 'user';
          await invoke('ui_response', {
            requestId: command.requestId,
            response: { state, actor, history: current.history.map((adjustments) => ({ adjustments })) },
            error: null,
          });
          return;
        } else if (command.kind === 'history-state') {
          const current = useEditorStore.getState();
          const index = command.historyIndex;
          if (current.selectedImage?.path !== command.path || !current.selectedImage.isReady) {
            throw new Error('Active image changed before the history snapshot read');
          }
          if (index === undefined || !Number.isSafeInteger(index) || index < 0 || index >= current.history.length) {
            throw new Error('historyIndex is outside the active editor history');
          }
          await invoke('ui_response', {
            requestId: command.requestId,
            response: {
              imagePath: command.path,
              historyIndex: index,
              historyLabel: current.historyDetails[index]?.label ?? (index === 0 ? 'Initial State' : 'Adjustment'),
              adjustments: current.history[index],
            },
            error: null,
          });
          return;
        } else if (command.kind === 'history-list' || command.kind === 'editor-context') {
          const editor = useEditorStore.getState();
          if (command.path && (editor.selectedImage?.path !== command.path || !editor.selectedImage.isReady)) {
            throw new Error('Active image changed before the MCP read');
          }
          const current = useEditorStore.getState();
          let appliedPreset = null;
          let appliedStyles: Array<{
            presetId: string;
            name: string;
            amount: number;
            position: number;
            bakedIn: boolean;
          }> = [];
          if (command.kind === 'editor-context' && current.selectedImage?.isReady) {
            const path = current.selectedImage.path;
            await loadAppliedPreset(path);
            const record = useAppliedPresetStore.getState().records[path];
            if (
              record &&
              (!record.stack || record.stack.entries.length > 0) &&
              (await hashPresetAdjustments(current.adjustments)) === record.adjustmentsHash
            )
              appliedPreset = {
                id: await presetCatalogSelector('preset', record.id),
                name: record.name,
                amount: record.amount,
              };
            appliedStyles = await Promise.all(
              (record?.stack?.entries ?? []).map(async (entry, index) => ({
                presetId: await presetCatalogSelector('preset', entry.presetId),
                name: entry.name,
                amount: entry.amount,
                position: index + 1,
                bakedIn: !!entry.bakedIn,
              })),
            );
            if (
              useEditorStore.getState().adjustments !== current.adjustments ||
              useEditorStore.getState().selectedImage !== current.selectedImage
            )
              throw new Error('Active image or edit changed during context read; retry');
          }
          const response =
            command.kind === 'history-list'
              ? {
                  imagePath: command.path,
                  historyIndex: current.historyIndex,
                  canUndo: current.historyIndex > 0,
                  canRedo: current.historyIndex < current.history.length - 1,
                  entries: current.history.map((snapshot, index) => ({
                    index,
                    active: index === current.historyIndex,
                    undone: index > current.historyIndex,
                    ...(current.historyDetails[index] ??
                      (index === 0 || !snapshot || !current.history[index - 1]
                        ? {
                            label: current.historyLabels[index] || 'Initial State',
                            actor: 'user',
                            changedKeys: [],
                            timestamp: null,
                          }
                        : {
                            ...describeHistoryChange(current.history[index - 1]!, snapshot, 'user'),
                            timestamp: null,
                          })),
                  })),
                }
              : {
                  imagePath: current.selectedImage?.isReady ? current.selectedImage.path : null,
                  editRevision: current.selectedImage?.isReady
                    ? (await syncState(current.selectedImage.path, command.generation)).editRevision
                    : null,
                  dimensions: current.selectedImage?.isReady
                    ? { width: current.selectedImage.width, height: current.selectedImage.height }
                    : null,
                  virtualCopy: current.selectedImage?.path.includes('?vc=')
                    ? current.selectedImage.path.split('?vc=').at(-1)
                    : null,
                  exif: Object.fromEntries(
                    [
                      'Make',
                      'Model',
                      'LensModel',
                      'FNumber',
                      'ExposureTime',
                      'PhotographicSensitivity',
                      'ISO',
                      'FocalLength',
                      'DateTimeOriginal',
                    ]
                      .filter((key) => current.selectedImage?.exif?.[key] !== undefined)
                      .map((key) => {
                        const value = current.selectedImage?.exif?.[key];
                        return [key, key === 'ExposureTime' ? formatShutterSpeed(value) : value];
                      }),
                  ),
                  crop: current.selectedImage?.isReady ? current.adjustments.crop : null,
                  maskCount: current.selectedImage?.isReady ? current.adjustments.masks.length : 0,
                  masks: (current.selectedImage?.isReady ? current.adjustments.masks.slice(0, 256) : []).map(
                    (mask) => ({
                      id: mask.id,
                      name: String(mask.name ?? '').slice(0, 128),
                      opacity: mask.opacity,
                      visible: mask.visible,
                    }),
                  ),
                  appliedPreset,
                  appliedStyles,
                  activePanel: useUIStore.getState().activePanel,
                  activePanels: useUIStore.getState().activePanels,
                  activeMaskContainerId: current.activeMaskContainerId,
                  activeMaskId: current.activeMaskId,
                  cardMode: isPathInCardRoot(command.path.split('?vc=')[0], useLibraryStore.getState().cardBrowseRoot),
                };
          await invoke('ui_response', { requestId: command.requestId, response, error: null });
          return;
        } else if (command.kind === 'undo' || command.kind === 'redo') {
          const editor = useEditorStore.getState();
          if (editor.selectedImage?.path !== command.path || !editor.selectedImage.isReady) {
            throw new Error('Active image changed before the MCP history action');
          }
          debouncedSetHistory.flush();
          const before = useEditorStore.getState();
          const previousRenderVersion = before.previewRenderVersion;
          before[command.kind]();
          const after = useEditorStore.getState();
          if (after.historyIndex !== before.historyIndex) {
            renderPending = !(await waitForAdjustmentRender(command.path, previousRenderVersion, after.adjustments));
          }
        } else if (command.kind === 'get-histogram') {
          const histogram = await waitForHistogram(command.path);
          const response: McpHistogramResponse = {
            imagePath: command.path,
            histogram,
            channelCount: 256,
            isSelected: true,
          };
          await invoke('ui_response', {
            requestId: command.requestId,
            response,
            error: null,
          });
          return;
        } else {
          if (command.baseAdjustments && useEditorStore.getState().selectedImage?.path !== command.path) {
            throw new Error('Active image changed in the meantime; read the current revision and retry');
          }
          if (useEditorStore.getState().selectedImage?.path !== command.path) {
            await selectImageRef.current(command.path, true);
            await waitForImage(command.path);
          }

          let nextAdjustments: Adjustments;
          if (command.kind === 'reset-adjustments') {
            // Same result as the library's reset, but as an undoable step;
            // autosave writes it to the sidecar like any other edit.
            const before = useEditorStore.getState();
            nextAdjustments = await createResetAdjustmentsWithLensDefaults(before.selectedImage);
            const current = useEditorStore.getState();
            if (current.selectedImage?.path !== command.path || current.adjustments !== before.adjustments) {
              throw new Error('Active edit changed while preparing Reset');
            }
          } else if (command.adjustments) {
            nextAdjustments = normalizeMcpAdjustments(command.adjustments, useEditorStore.getState().adjustments);
          } else {
            throw new Error('MCP adjustment command did not include adjustments');
          }
          if (command.kind === 'reset-adjustments') rememberStyleSnapshot(command.path, nextAdjustments, null);
          renderPending = !(await applyEdit(
            command.path,
            nextAdjustments,
            command.baseAdjustments,
            command.label,
            command.kind === 'reset-adjustments' && !!activeStyleStack()?.entries.length,
          ));
        }

        const response = await syncState(command.path, command.generation);
        const history = useEditorStore.getState();
        await invoke('ui_response', {
          requestId: command.requestId,
          response: {
            ...response,
            isSelected: true,
            renderPending,
            ...(['undo', 'redo'].includes(command.kind)
              ? {
                  historyIndex: history.historyIndex,
                  historyLabel: history.historyDetails[history.historyIndex]?.label ?? 'Initial State',
                  canUndo: history.historyIndex > 0,
                  canRedo: history.historyIndex < history.history.length - 1,
                }
              : {}),
          },
          error: null,
        });
      } catch (error) {
        await invoke('ui_response', {
          requestId: command.requestId,
          response: {},
          error: error instanceof Error ? error.message : String(error),
        }).catch((responseError) => console.warn('Failed to report MCP UI error:', responseError));
      }
    });

    return () => {
      active = false;
      unlistenPromise.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, [available]);
}
