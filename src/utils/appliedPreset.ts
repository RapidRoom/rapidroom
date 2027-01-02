import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { create } from 'zustand';
import { normalizeLoadedAdjustments, type Adjustments } from './adjustments';
import type { Preset } from '../types/editor';
import { useLibraryStore } from '../store/useLibraryStore';
import { isPathInCardRoot } from './cardMode';
import { useEditorStore } from '../store/useEditorStore';
import { followPhoto, onPhotosRenamed, queuePhotoWrite, registerPhotoWriteIntent } from './photoWriteQueue';
import { batchesOf } from './autoSyncBatch';
import { showHistoryWarning } from './savedHistory';
import { noteSaveMade } from './rapidroom/writtenMeanwhile';
import { keepManualStyleEdits, loadStyleStack, migrateAppliedStyle, type StyleStack } from './styleStack';

export interface AppliedPreset {
  id: string;
  name: string;
  amount: number;
  adjustmentsHash: string;
  stack?: StyleStack;
}

export const useAppliedPresetStore = create<{ records: Record<string, AppliedPreset | null> }>(() => ({ records: {} }));
const snapshots = new Map<string, WeakMap<Adjustments, StyleStack | null>>();
export function styleSnapshot(path: string, adjustments: Adjustments): StyleStack | null | undefined {
  return snapshots.get(path)?.get(adjustments);
}
export function rememberStyleSnapshot(path: string, adjustments: Adjustments, stack: StyleStack | null): void {
  let map = snapshots.get(path);
  if (!map) snapshots.set(path, (map = new WeakMap()));
  map.set(adjustments, stack);
}
export function appliedPresetLoading(path: string): boolean {
  return loads.has(path);
}
/** Never the same for two changes, so that one can't pass for another once a rename moved it. */
let lastGeneration = 0;
const generations = new Map<string, number>();
const nextGeneration = (path: string) => {
  generations.set(path, ++lastGeneration);
  return lastGeneration;
};
const loads = new Map<string, Promise<void>>();
const writes = new Map<string, Promise<void>>();
const hashes = new WeakMap<Adjustments, Promise<string>>();

function canonical(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === 'object') {
    return Object.fromEntries(
      Object.entries(value)
        .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
        .map(([key, child]) => [key, canonical(child)]),
    );
  }
  return value;
}

export function hashPresetAdjustments(adjustments: Adjustments): Promise<string> {
  let pending = hashes.get(adjustments);
  if (!pending) {
    // Not in the hashes that were saved before this key existed.
    const { lensNoZoomOut: _, ...controls } = normalizeLoadedAdjustments(adjustments) as Adjustments;
    // Autosave derives EXIF profile names in Auto mode and regenerates selected
    // profile coefficients. Hash user controls, not those per-photo cache values.
    if (controls.lensCorrectionMode === 'auto') {
      controls.lensMaker = null;
      controls.lensModel = null;
      controls.lensDistortionParams = null;
    } else if (
      typeof controls.lensMaker === 'string' &&
      controls.lensMaker.trim() &&
      typeof controls.lensModel === 'string' &&
      controls.lensModel.trim()
    ) {
      controls.lensDistortionParams = null;
    }
    const bytes = new TextEncoder().encode(JSON.stringify(canonical(controls)));
    pending = crypto.subtle
      .digest('SHA-256', bytes)
      .then(
        (buffer) => 'sha256-v1:' + [...new Uint8Array(buffer)].map((b) => b.toString(16).padStart(2, '0')).join(''),
      );
    hashes.set(adjustments, pending);
  }
  return pending;
}

function setRecord(path: string, record: AppliedPreset | null): void {
  useAppliedPresetStore.setState((state) => ({ records: { ...state.records, [path]: record } }));
}

export function waitForAppliedPresetWrites(path?: string): Promise<unknown> {
  return Promise.all(path === undefined ? writes.values() : [writes.get(path)]);
}

/** The photo's newest record while it is not in the file yet, otherwise undefined. */
export function unsavedAppliedPreset(path: string): AppliedPreset | null | undefined {
  return writes.has(path) ? useAppliedPresetStore.getState().records[path] : undefined;
}

export function cacheAppliedPreset(
  path: string,
  record: AppliedPreset | null,
  adjustments: Adjustments,
  stack: StyleStack | null,
): void {
  nextGeneration(path);
  rememberStyleSnapshot(path, adjustments, stack);
  setRecord(path, record);
}

export function loadAppliedPreset(path: string): Promise<void> {
  const current = useEditorStore.getState();
  const records = useAppliedPresetStore.getState().records;
  if (
    current.selectedImage?.path === path &&
    Object.hasOwn(records, path) &&
    styleSnapshot(path, current.adjustments) !== undefined
  )
    return Promise.resolve();
  const existing = loads.get(path);
  if (existing) return existing;
  const generation = generations.get(path) ?? 0;
  // Not after a rename either: the name can be another photo's now.
  const isCurrent = () => loads.get(path) === pending && (generations.get(path) ?? 0) === generation;
  // Pending writes already have the newest in-memory record. Reading through
  // their debounce would block MCP and can read an older sidecar on navigation.
  const pending: Promise<void> = (
    writes.has(path) && Object.hasOwn(records, path)
      ? Promise.resolve(records[path])
      : invoke<AppliedPreset | null>('load_applied_preset', { path })
  )
    .then(async (record) => {
      if (!isCurrent()) return;
      const editor = useEditorStore.getState();
      const adjustments = editor.adjustments;
      if (editor.selectedImage?.path === path && editor.selectedImage.isReady) {
        const stack = !record
          ? null
          : record.stack
            ? keepManualStyleEdits(loadStyleStack(record.stack, adjustments), adjustments)
            : (await hashPresetAdjustments(adjustments)) === record.adjustmentsHash
              ? migrateAppliedStyle(record, adjustments)
              : null;
        if (
          !isCurrent() ||
          useEditorStore.getState().adjustments !== adjustments ||
          useEditorStore.getState().selectedImage?.path !== path
        )
          return;
        rememberStyleSnapshot(path, adjustments, stack);
        if (stack && record) record = { ...record, stack };
      }
      if (isCurrent()) setRecord(path, record);
    })
    .catch(() => {
      // A damaged/unreadable sidecar must not stop Develop from opening a photo.
      if (isCurrent()) setRecord(path, null);
    })
    .finally(() => {
      if (loads.get(path) === pending) loads.delete(path);
    });
  loads.set(path, pending);
  return pending;
}

onPhotosRenamed((follow) => {
  const { records } = useAppliedPresetStore.getState();
  const names = new Set([generations, writes, loads, snapshots].flatMap((map): string[] => [...map.keys()]));
  Object.keys(records).forEach((path) => names.add(path));
  const moves = [...names].map((from) => ({ from, to: follow(from) })).filter(({ from, to }) => from !== to);
  if (!moves.length) return;
  const leaving = new Set(moves.map(({ from }) => from));
  // A Style set under the new name, right before the rename was over, is the newer one.
  const arriving = moves.filter(({ to }) => to !== null && (leaving.has(to) || !writes.has(to)));
  // All at once: a name can go from one of these photos to another.
  const moved = <T>(entries: Iterable<[string, T]>): Array<[string, T]> => {
    const before = new Map(entries);
    const gone = new Set([...leaving, ...arriving.map(({ to }) => to)]);
    return [
      ...[...before].filter(([path]) => !gone.has(path)),
      ...arriving.flatMap(({ from, to }): Array<[string, T]> => (before.has(from) ? [[to!, before.get(from)!]] : [])),
    ];
  };
  const move = <T>(map: Map<string, T>) => {
    const entries = moved(map);
    map.clear();
    entries.forEach(([path, value]) => map.set(path, value));
  };
  move(generations);
  move(writes);
  move(snapshots);
  // What these read can be from before the rename.
  moves.forEach(({ from, to }) => [from, to].forEach((path) => path !== null && loads.delete(path)));
  useAppliedPresetStore.setState({ records: Object.fromEntries(moved(Object.entries(records))) });
  // The Editor can have opened the photo under its new name before its Styles were there.
  const open = useEditorStore.getState().selectedImage?.path;
  if (arriving.some(({ to }) => to === open)) void loadAppliedPreset(open!);
});

function persistAppliedPreset(path: string, record: AppliedPreset | null, adjustments: Adjustments): Promise<void> {
  const generation = nextGeneration(path);
  setRecord(path, record);
  // Import must see the intent before hashing, debounce or a preceding write.
  const intent = registerPhotoWriteIntent(path, adjustments, !!record?.stack);
  // A rename that ends before the write can give the old name to another photo.
  const photo: { path: string | null } = { path };
  const unfollow = followPhoto(photo);
  const isNewest = () => photo.path !== null && generations.get(photo.path) === generation;
  const sent = record?.stack ? noteSaveMade(path, adjustments) : null;
  const pending = (writes.get(path) ?? Promise.resolve())
    .then(async () => {
      if (!isNewest()) return;
      const saved = record ? { ...record, adjustmentsHash: await hashPresetAdjustments(adjustments) } : null;
      if (!isNewest()) return;
      setRecord(photo.path!, saved);
      await new Promise((resolve) => setTimeout(resolve, 250));
      if (!isNewest()) return;
      if (!isPathInCardRoot(photo.path!, useLibraryStore.getState().cardBrowseRoot)) {
        await queuePhotoWrite(
          photo.path!,
          async (target) => {
            const take = await sent?.writtenSince(target);
            const controls = take ? take(adjustments) : adjustments;
            const record =
              saved && controls !== adjustments
                ? { ...saved, adjustmentsHash: await hashPresetAdjustments(controls) }
                : saved;
            if (!isNewest()) return;
            if (record !== saved) setRecord(target, record);
            const warning = await invoke<string | null>('save_applied_preset', {
              path: target,
              record,
              ...(saved?.stack ? { adjustments: controls } : {}),
              ...batchesOf(adjustments, target),
            });
            sent?.end(controls);
            if (warning) showHistoryWarning(target, warning);
          },
          adjustments,
          async (target) => {
            if (!isNewest()) return;
            // An imported packet consumed these controls. Retain the captured
            // Style recipe/Amount while leaving the native import's pixels alone;
            // loading it reconciles imported differences as manual edits.
            await invoke('save_applied_preset', { path: target, record: saved });
          },
          intent,
        );
      }
    })
    .catch(() => {
      if (isNewest()) toast.error(i18n.t('editor.presets.stylesNotSaved'));
    })
    .finally(() => {
      intent.release();
      sent?.end();
      unfollow();
      if (photo.path !== null && writes.get(photo.path) === pending) writes.delete(photo.path);
    });
  writes.set(path, pending);
  return pending;
}

export function rememberAppliedPreset(
  path: string,
  preset: Pick<Preset, 'id' | 'name'>,
  amount: number,
  adjustments: Adjustments,
  stack?: StyleStack,
): Promise<void> {
  return persistAppliedPreset(
    path,
    { id: preset.id, name: preset.name, amount, adjustmentsHash: '', ...(stack ? { stack } : {}) },
    adjustments,
  );
}

export function rememberAppliedStyleStack(
  path: string,
  stack: StyleStack | null,
  adjustments: Adjustments,
): Promise<void> {
  rememberStyleSnapshot(path, adjustments, stack);
  if (!stack?.entries.length) return persistAppliedPreset(path, null, adjustments);
  const last = stack.entries.at(-1);
  return rememberAppliedPreset(
    path,
    { id: last?.presetId ?? 'rapidroom-empty-style-stack', name: last?.name ?? 'Styles' },
    last?.amount ?? 0,
    adjustments,
    stack,
  );
}
