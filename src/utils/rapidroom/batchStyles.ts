import { invoke } from '@tauri-apps/api/core';
import type { BatchSidecarResult } from '../../hooks/useEditorActions';
import type { Preset } from '../../types/editor';
import { INITIAL_ADJUSTMENTS, normalizeLoadedAdjustments, type Adjustments } from '../adjustments';
import { hashPresetAdjustments, type AppliedPreset } from '../appliedPreset';
import { presetUnavailableReason } from '../presetBrowser';
import { changeStyleStack, migrateAppliedStyle, STYLE_STACK_LIMIT, type StyleStack } from '../styleStack';
import { sameAdjustmentValue } from '../editHistory';

const CHUNK_SIZE = 8;
const CONFIRM_ABOVE = 200;

interface BatchStylePhoto {
  saved: string;
  adjustments: Adjustments | null;
  record: AppliedPreset | null;
  size: [number, number] | null;
  cameraModel: string | null;
}

interface StyleState {
  saved: string;
  adjustments: Adjustments;
  record: AppliedPreset | null;
  stack: StyleStack | null;
}

export interface StyleEdit {
  path: string;
  before: StyleState;
  after: StyleState;
}

export interface BatchStyleResult extends BatchSidecarResult {
  edits: StyleEdit[];
  canceled: boolean;
  skipped: number;
}

export interface BatchStyleControls {
  signal: AbortSignal;
  progress(phase: 'reading' | 'writing', current: number, total: number): void;
  confirm(kind: 'large' | 'full', count: number): Promise<boolean>;
  updated?(edit: StyleEdit): void;
}

async function readPhoto(path: string, preset: Preset) {
  const photo = await invoke<BatchStylePhoto>('read_batch_style_photo', {
    path,
    needsSize: Boolean(preset.adjustments.masks?.some((mask) => mask.relativeToImage)),
    needsCamera: Boolean(preset.cameraModelRestriction),
  });
  const adjustments: Adjustments = normalizeLoadedAdjustments(photo.adjustments ?? INITIAL_ADJUSTMENTS);
  const record = photo.record;
  const stack = record?.stack
    ? {
        ...record.stack,
        base: normalizeLoadedAdjustments(record.stack.base),
        result: normalizeLoadedAdjustments(record.stack.result),
      }
    : record && (await hashPresetAdjustments(adjustments)) === record.adjustmentsHash
      ? migrateAppliedStyle(record, adjustments)
      : null;
  return { ...photo, before: { saved: photo.saved, adjustments, record, stack } };
}

async function planEdit(
  path: string,
  photo: Awaited<ReturnType<typeof readPhoto>>,
  preset: Preset,
): Promise<StyleEdit> {
  const reason = presetUnavailableReason(preset, photo.cameraModel ?? undefined);
  if (reason) throw new Error(reason);
  const { before } = photo;
  const needsSize =
    preset.adjustments.masks?.some((mask) => mask.relativeToImage) ||
    before.stack?.entries.some(
      (entry) => !entry.bakedIn && entry.adjustments.masks?.some((mask) => mask.relativeToImage),
    );
  if (needsSize && !photo.size) throw new Error('Photo dimensions could not be read');
  const [width, height] = photo.size ?? [0, 0];
  // Develop treats a record without entries as no stack (presetApplication.ts stylePlan).
  let stack = changeStyleStack(
    before.stack?.entries.length ? before.stack : null,
    before.adjustments,
    { preset, amount: 100 },
    { width, height },
  );
  // The Develop action leaves current controls untouched when the stack entries are unchanged.
  if (sameAdjustmentValue(before.stack?.entries ?? [], stack.entries)) {
    stack = { ...stack, result: before.adjustments };
  }
  const adjustments = stack.result;
  const last = stack.entries.at(-1)!;
  const record = {
    id: last.presetId,
    name: last.name,
    amount: last.amount,
    adjustmentsHash: await hashPresetAdjustments(adjustments),
    stack,
  };
  return {
    path,
    before,
    after: { saved: JSON.stringify({ adjustments, appliedPreset: record }), adjustments, record, stack },
  };
}

async function writeChunk(
  chunk: StyleEdit[],
  label: string,
  result: BatchStyleResult,
  updated: BatchStyleControls['updated'],
) {
  if (!chunk.length) return;
  let response: BatchSidecarResult;
  try {
    response = await invoke<BatchSidecarResult>('write_batch_style_photos', {
      edits: chunk.map(({ path, before, after }) => ({
        path,
        expected: before.saved,
        next: after.saved,
        baseline: before.adjustments,
        restoredBaseline: after.adjustments,
        label,
      })),
    });
  } catch (error) {
    response = { succeeded: [], failed: chunk.map(({ path }) => ({ path, error: String(error) })) };
  }
  result.succeeded.push(...response.succeeded);
  result.failed.push(...response.failed);
  const succeeded = new Set(response.succeeded);
  for (const edit of chunk) {
    if (!succeeded.has(edit.path)) continue;
    result.edits.push(edit);
    updated?.(edit);
  }
}

const emptyResult = (): BatchStyleResult => ({ succeeded: [], failed: [], edits: [], canceled: false, skipped: 0 });

export async function applyStyleToSelection(
  paths: string[],
  preset: Preset,
  label: string,
  controls: BatchStyleControls,
): Promise<BatchStyleResult> {
  const result = emptyResult();
  const targets = [...new Set(paths)];
  if (
    controls.signal.aborted ||
    (targets.length > CONFIRM_ABOVE && !(await controls.confirm('large', targets.length)))
  ) {
    return { ...result, canceled: true };
  }

  const photos: { path: string; photo: Awaited<ReturnType<typeof readPhoto>> }[] = [];
  let full = 0;
  controls.progress('reading', 0, targets.length);
  for (let i = 0; i < targets.length && !controls.signal.aborted; i += CHUNK_SIZE) {
    await Promise.all(
      targets.slice(i, i + CHUNK_SIZE).map(async (path) => {
        try {
          const photo = await readPhoto(path, preset);
          const entries = photo.before.stack?.entries ?? [];
          if (entries.length >= STYLE_STACK_LIMIT && !entries.some((entry) => entry.presetId === preset.id)) {
            full++;
          } else {
            photos.push({ path, photo });
          }
        } catch (error) {
          result.failed.push({ path, error: String(error) });
        }
      }),
    );
    controls.progress('reading', Math.min(i + CHUNK_SIZE, targets.length), targets.length);
  }
  if (controls.signal.aborted) return { ...result, canceled: true };
  if (full && !(await controls.confirm('full', full))) return { ...emptyResult(), canceled: true };

  result.skipped = full;
  controls.progress('writing', 0, photos.length);
  for (let i = 0; i < photos.length && !controls.signal.aborted; i += CHUNK_SIZE) {
    const plans = await Promise.all(
      photos.slice(i, i + CHUNK_SIZE).map(async ({ path, photo }) => {
        try {
          return await planEdit(path, photo, preset);
        } catch (error) {
          result.failed.push({ path, error: String(error) });
          return null;
        }
      }),
    );
    if (controls.signal.aborted) break;
    await writeChunk(
      plans.filter((plan) => plan !== null),
      label,
      result,
      controls.updated,
    );
    controls.progress('writing', Math.min(i + CHUNK_SIZE, photos.length), photos.length);
  }
  result.canceled = controls.signal.aborted;
  return result;
}

export async function undoStyleSelection(
  edits: StyleEdit[],
  label: string,
  controls: Pick<BatchStyleControls, 'progress' | 'updated'>,
): Promise<BatchStyleResult> {
  const result = emptyResult();
  controls.progress('writing', 0, edits.length);
  for (let i = 0; i < edits.length; i += CHUNK_SIZE) {
    const chunk = edits
      .slice(i, i + CHUNK_SIZE)
      .map(({ path, before, after }) => ({ path, before: after, after: before }));
    await writeChunk(chunk, label, result, controls.updated);
    controls.progress('writing', Math.min(i + CHUNK_SIZE, edits.length), edits.length);
  }
  return result;
}
