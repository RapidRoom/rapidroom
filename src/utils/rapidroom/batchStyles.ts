import { invoke } from '@tauri-apps/api/core';
import type { BatchSidecarResult } from '../../hooks/useEditorActions';
import type { Preset } from '../../types/editor';
import { INITIAL_ADJUSTMENTS, normalizeLoadedAdjustments, type Adjustments } from '../adjustments';
import { hashPresetAdjustments, type AppliedPreset } from '../appliedPreset';
import { presetUnavailableReason } from '../presetBrowser';
import { changeStyleStack, migrateAppliedStyle, STYLE_STACK_LIMIT, type StyleStack } from '../styleStack';
import { toast } from 'react-toastify';
import { sameAdjustmentValue } from '../editHistory';
import type { BatchMark } from '../autoSyncBatch';

export const CHUNK_SIZE = 8;
const CONFIRM_ABOVE = 200;

interface BatchStylePhoto {
  saved: string;
  adjustments: Adjustments | null;
  pasted?: Partial<Adjustments> | null;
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
  canceled: boolean;
  skipped: number;
}

export interface BatchStyleControls {
  amount?: number;
  signal: AbortSignal;
  progress(phase: 'reading' | 'writing', current: number, total: number): void;
  confirm(kind: 'large' | 'full', count: number): Promise<boolean>;
  updated?(edit: StyleEdit): void;
  /** Called before the first write; its result goes along with every write. */
  startWriting?(): { batches?: BatchMark[] };
}

export const hasRelativeMasks = ({ adjustments }: Pick<Preset, 'adjustments'>) =>
  Boolean(adjustments.masks?.some((mask) => mask.relativeToImage));

/** With a `patch`, also gives what an ordinary paste of it would leave in the photo. */
export async function readStylePhoto(
  path: string,
  needs: { needsSize: boolean; needsCamera: boolean; patch?: Partial<Adjustments> },
) {
  const photo = await invoke<BatchStylePhoto>('read_batch_style_photo', { path, ...needs });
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

const readPhoto = (path: string, preset: Preset) =>
  readStylePhoto(path, {
    needsSize: hasRelativeMasks(preset),
    needsCamera: Boolean(preset.cameraModelRestriction),
  });

export async function styleState(adjustments: Adjustments, stack: StyleStack | null): Promise<StyleState> {
  const last = stack?.entries.at(-1);
  const record =
    stack && last
      ? {
          id: last.presetId,
          name: last.name,
          amount: last.amount,
          adjustmentsHash: await hashPresetAdjustments(adjustments),
          stack,
        }
      : null;
  return { saved: JSON.stringify({ adjustments, appliedPreset: record }), adjustments, record, stack };
}

async function planEdit(
  path: string,
  photo: Awaited<ReturnType<typeof readPhoto>>,
  preset: Preset,
  amount: number,
): Promise<StyleEdit> {
  const reason = presetUnavailableReason(preset, photo.cameraModel ?? undefined);
  if (reason) throw new Error(reason);
  const { before } = photo;
  const needsSize =
    hasRelativeMasks(preset) || before.stack?.entries.some((entry) => !entry.bakedIn && hasRelativeMasks(entry));
  if (needsSize && !photo.size) throw new Error('Photo dimensions could not be read');
  const [width, height] = photo.size ?? [0, 0];
  // Develop treats a record without entries as no stack (presetApplication.ts stylePlan).
  let stack = changeStyleStack(
    before.stack?.entries.length ? before.stack : null,
    before.adjustments,
    { preset, amount },
    { width, height },
  );
  // The Develop action leaves current controls untouched when the stack entries are unchanged.
  if (sameAdjustmentValue(before.stack?.entries ?? [], stack.entries)) {
    stack = { ...stack, result: before.adjustments };
  }
  return { path, before, after: await styleState(stack.result, stack) };
}

export async function writeChunk(
  chunk: StyleEdit[],
  label: string,
  batch: { batches?: BatchMark[] },
  result: BatchSidecarResult,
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
      ...batch,
    });
  } catch (error) {
    response = { succeeded: [], failed: chunk.map(({ path }) => ({ path, error: String(error) })) };
  }
  result.succeeded.push(...response.succeeded);
  result.failed.push(...response.failed);
  const succeeded = new Set(response.succeeded);
  for (const edit of chunk) {
    if (!succeeded.has(edit.path)) continue;
    updated?.(edit);
  }
}

// Paste and Rust errors name no photo, so list which photos were not changed and why.
export function reportFailures(failed: { path: string; error: string }[]) {
  if (!failed.length) return;
  const name = (path: string) => path.split('?vc=')[0].split(/[\\/]/).pop() ?? path;
  const lines = failed.slice(0, 10).map(({ path, error }) => `${name(path)}: ${error}`);
  if (failed.length > 10) lines.push(`… +${failed.length - 10}`);
  toast.error(lines.join('\n'));
}

const emptyResult = (): BatchStyleResult => ({ succeeded: [], failed: [], canceled: false, skipped: 0 });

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
  const batch = (photos.length && controls.startWriting?.()) || {};
  controls.progress('writing', 0, photos.length);
  for (let i = 0; i < photos.length && !controls.signal.aborted; i += CHUNK_SIZE) {
    const plans = await Promise.all(
      photos.slice(i, i + CHUNK_SIZE).map(async ({ path, photo }) => {
        try {
          return await planEdit(path, photo, preset, controls.amount ?? 100);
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
      batch,
      result,
      controls.updated,
    );
    controls.progress('writing', Math.min(i + CHUNK_SIZE, photos.length), photos.length);
  }
  result.canceled = controls.signal.aborted;
  return result;
}
