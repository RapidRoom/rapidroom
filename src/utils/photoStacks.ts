import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import i18next from 'i18next';
import { Invokes } from '../types/invokes';
import { guardOfflineCommand } from '../utils/offlinePolicy';
import { ImageFile } from '../types/library';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { expandGroupedPaths } from './imageGrouping';
import { getGroupingMode } from './groupingMode';
import { followPhotos } from './photoWriteQueue';
import { editorPhotoPath } from './rapidroom/failedPhoto';
import type { ValueEdit } from './rapidroom/pendingValues';
import { acceptStackUpdates, recordStackStep, type StackUpdate } from './rapidroom/stackSteps';
import { valueLine } from './rapidroom/valueLine';

const folder = (path: string) => path.substring(0, Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')));
export const isStackedPhoto = (image: ImageFile) =>
  !!image.stack && !image.is_virtual_copy && !image.path.includes('?vc=');
export const stackKey = (image: ImageFile) => `${folder(image.path)}\0${image.stack?.id}`;

const byPosition = (a: ImageFile, b: ImageFile) =>
  a.stack!.position - b.stack!.position || a.path.localeCompare(b.path);

interface StackBadgeInfo {
  key: string;
  count: number;
}
const indexes = new WeakMap<ImageFile[], { members: Map<string, ImageFile[]>; badges: Map<string, StackBadgeInfo> }>();
function stackIndex(images: ImageFile[]) {
  const existing = indexes.get(images);
  if (existing) return existing;
  const members = new Map<string, ImageFile[]>();
  for (const image of images) {
    if (!isStackedPhoto(image)) continue;
    const key = stackKey(image);
    const group = members.get(key) ?? [];
    group.push(image);
    members.set(key, group);
  }
  const badges = new Map<string, StackBadgeInfo>();
  for (const [key, group] of members) {
    group.sort(byPosition);
    const info = { key, count: group.length };
    for (const image of group) badges.set(image.path, info);
  }
  const index = { members, badges };
  indexes.set(images, index);
  return index;
}

// Shared by every badge: one index build per immutable image-list update,
// then constant-time selectors rather than a full scan on every row render.
export function stackBadgeInfo(images: ImageFile[], path: string) {
  return stackIndex(images).badges.get(path);
}

// `all` is the unfiltered list. A collapsed stack is represented by its stored
// cover (lowest position among ALL members) and is hidden when the cover does
// not pass the filter, so rating or flagging the cover never makes a hidden
// member appear. Expanded stacks show whichever members pass the filter.
export function collapseStacks(images: ImageFile[], expanded: Set<string>, all: ImageFile[] = images): ImageFile[] {
  const covers = stackIndex(all).members;
  const buckets = new Map<string, ImageFile[]>();
  for (const image of images) {
    if (!isStackedPhoto(image)) continue;
    const key = stackKey(image);
    const members = buckets.get(key) ?? [];
    members.push(image);
    buckets.set(key, members);
  }
  const emitted = new Set<string>();
  return images.flatMap((image) => {
    if (!isStackedPhoto(image)) return [image];
    const key = stackKey(image);
    if (emitted.has(key)) return [];
    emitted.add(key);
    const members = buckets.get(key)!.sort(byPosition);
    if (expanded.has(key)) return members;
    const cover = members.find((m) => m.path === covers.get(key)?.[0]?.path);
    return cover ? [cover] : [];
  });
}

export function expandStackPaths(images: ImageFile[], paths: string[]): string[] {
  const index = stackIndex(images);
  const keys = new Set(paths.map((path) => index.badges.get(path)?.key).filter((key): key is string => !!key));
  return [...new Set([...paths, ...[...keys].flatMap((key) => index.members.get(key)!.map((image) => image.path))])];
}

export function toggleStack(key: string) {
  const library = useLibraryStore.getState();
  const ui = useUIStore.getState();
  let editorCover: string | undefined;
  if (library.expandedStacks.has(key)) {
    const members = stackIndex(library.imageList).members.get(key) ?? [];
    const cover = members[0];
    const paths = new Set(members.map((image) => image.path));
    const selected =
      ui.activeView === 'editor' ? [editorPhotoPath()] : [library.libraryActivePath, ...library.multiSelectedPaths];
    const touched = selected.some((path) => path && path !== cover?.path && paths.has(path));
    if (cover && touched) {
      library.setLibrary({
        libraryActivePath: cover.path,
        multiSelectedPaths: [cover.path],
        selectionAnchorPath: cover.path,
      });
      if (ui.activeView === 'editor') editorCover = cover.path;
    }
  }
  useLibraryStore.getState().setLibrary((state) => {
    const expandedStacks = new Set(state.expandedStacks);
    if (expandedStacks.has(key)) expandedStacks.delete(key);
    else expandedStacks.add(key);
    return { expandedStacks };
  });
  // Use the normal navigation path: it flushes the old draft and loads the
  // new photo, instead of only changing the filmstrip's active highlight.
  if (editorCover) ui.imageSelectHandler?.(editorCover, true);
}

const LABELS = {
  stack: (count: number) => i18next.t('stacks.undo.stack', { count }),
  unstack: (count: number) => i18next.t('stacks.undo.unstack', { count }),
  cover: () => i18next.t('stacks.undo.cover'),
};

// Serialize stack gestures; publish only after sidecars have been saved.
const inStackLine = valueLine();

export function editStack(paths: string[], action: 'stack' | 'unstack' | 'cover'): Promise<void> {
  if (!guardOfflineCommand(Invokes.EditPhotoStack)) return Promise.resolve();
  const run = async (selected: string[], edit: ValueEdit) => {
    if (!selected.length) return;
    const { imageList } = useLibraryStore.getState();
    const grouping = getGroupingMode();
    const targets = action === 'stack' ? expandGroupedPaths(imageList, selected, grouping) : selected;
    const updates = await invoke<StackUpdate[]>(Invokes.EditPhotoStack, { paths: targets, action });
    acceptStackUpdates(updates);
    recordStackStep(LABELS[action], updates, edit.at);
    if (action !== 'unstack') {
      useLibraryStore.getState().setLibrary({ multiSelectedPaths: [selected[0]], libraryActivePath: selected[0] });
    }
  };
  return inStackLine(paths, run).catch((error) => {
    toast.error(i18next.t('stacks.failed', { error: String(error) }));
  });
}

/** Makes all previewed stacks, as one undo step. Gives them with the names that their photos have by now. */
export async function applyStacks(groups: string[][]): Promise<string[][]> {
  const followed = groups.map(followPhotos);
  try {
    let applied: string[][] = [];
    await inStackLine(groups.flat(), async (_, edit) => {
      applied = followed.map(({ names }) => names()).filter((group) => group.length > 1);
      const updates = await invoke<StackUpdate[]>(Invokes.ApplyPhotoStacks, { groups: applied });
      acceptStackUpdates(updates);
      recordStackStep(LABELS.stack, updates, edit.at);
    });
    return applied;
  } finally {
    followed.forEach(({ stop }) => stop());
  }
}

export async function stackMergedResult(result: string, sources: string[]) {
  if (!useLibraryStore.getState().stackMergedResults) return;
  try {
    const updates = await invoke<StackUpdate[]>(Invokes.EditPhotoStack, {
      paths: [result, ...sources],
      action: 'stack',
    });
    acceptStackUpdates(updates);
  } catch (error) {
    toast.warning(i18next.t('stacks.mergeSaved', { error: String(error) }));
  }
}
