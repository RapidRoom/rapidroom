import { afterEach, describe, expect, it, vi } from 'vitest';
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
import { invoke } from '@tauri-apps/api/core';
import { startRename, startSwap } from '../test/renames';
import { ImageFile } from '../types/library';
import type { AppSettings } from '../types/settings';
import { buildImageGroups } from './imageGrouping';
import { collapseStacks, editStack, expandStackPaths, stackKey, toggleStack } from './photoStacks';
import { holdPhotoWrites } from './photoWriteQueue';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { useEditorStore } from '../store/useEditorStore';

const image = (path: string, position?: number, id = 'burst'): ImageFile =>
  ({
    path,
    stack: position === undefined ? null : { id, position },
    group_id: '/photos/pair',
    is_raw: path.endsWith('.raw'),
  }) as ImageFile;

describe('photo stacks shared by grid and filmstrip', () => {
  it('uses cover position and emits expanded members together in stored order', () => {
    const member = image('/photos/member.jpg', 1);
    const separate = image('/photos/separate.jpg');
    const cover = image('/photos/cover.raw', 0);
    const images = [member, separate, cover];
    expect(collapseStacks(images, new Set()).map((i) => i.path)).toEqual([cover.path, separate.path]);
    expect(collapseStacks(images, new Set([stackKey(cover)])).map((i) => i.path)).toEqual([
      cover.path,
      member.path,
      separate.path,
    ]);
  });
  it('keeps stacks distinct when a copied folder has the same IDs', () => {
    const a = image('/a/cover.raw', 0);
    const b = image('/a/member.jpg', 1);
    const c = image('/b/cover.raw', 0);
    expect(collapseStacks([a, b, c], new Set())).toEqual([a, c]);
    expect(expandStackPaths([a, b, c], [a.path])).toEqual([a.path, b.path]);
  });
  it('hides a collapsed stack whose cover fails the filter instead of showing another member', () => {
    const cover = { ...image('/photos/cover.jpg', 0), flag: 'pick' } as ImageFile;
    const member = image('/photos/member.jpg', 1);
    const all = [member, cover];
    // Unrated filter after rating the cover: only the unrated member passes.
    const unratedMembersOnly = [member];
    expect(collapseStacks(unratedMembersOnly, new Set(), all)).toEqual([]);
    expect(collapseStacks(all, new Set(), all)).toEqual([cover]);
    // An expanded stack follows the filter as normal.
    expect(collapseStacks(unratedMembersOnly, new Set([stackKey(cover)]), all)).toEqual([member]);
  });
  it('preserves explicit cover and expanded members with RAW+JPEG grouping enabled', () => {
    const raw = image('/photos/pair.raw', 1);
    const jpeg = image('/photos/pair.jpg', 0);
    const groups = buildImageGroups([raw, jpeg], 'raw');
    expect(collapseStacks(groups.displayList, new Set())).toEqual([jpeg]);
    expect(collapseStacks(groups.displayList, new Set([stackKey(jpeg)]))).toEqual([jpeg, raw]);
  });
});

it('does not hide or expand legacy virtual copies carrying a physical stack ID', () => {
  const physical = image('/photos/cover.raw', 0);
  const copy = { ...image('/photos/cover.raw?vc=copy', 0), is_virtual_copy: true };
  expect(collapseStacks([physical, copy], new Set())).toEqual([physical, copy]);
  expect(expandStackPaths([physical, copy], [copy.path])).toEqual([copy.path]);
  expect(expandStackPaths([physical, copy], [physical.path])).toEqual([physical.path]);
});

it('moves the selection to the cover when the active member is hidden by collapsing', () => {
  const cover = image('/photos/cover.jpg', 0);
  const member = image('/photos/member.jpg', 1);
  const key = stackKey(cover);
  useUIStore.getState().setUI({ activeView: 'library' });
  useLibraryStore.getState().setLibrary({
    imageList: [cover, member],
    expandedStacks: new Set([key]),
    libraryActivePath: member.path,
    multiSelectedPaths: [member.path],
  });
  toggleStack(key);
  const state = useLibraryStore.getState();
  expect(state.expandedStacks.has(key)).toBe(false);
  expect(state.libraryActivePath).toBe(cover.path);
  expect(state.multiSelectedPaths).toEqual([cover.path]);
});

it('uses normal editor navigation when a filmstrip collapse hides the loaded member', () => {
  const cover = image('/photos/cover.jpg', 0);
  const member = image('/photos/member.jpg', 1);
  const key = stackKey(cover);
  const navigate = vi.fn();
  useUIStore.setState({ activeView: 'editor', imageSelectHandler: navigate });
  useEditorStore.setState({
    selectedImage: {
      path: member.path,
      exif: {},
      width: 960,
      height: 640,
      isRaw: false,
      isReady: true,
      thumbnailUrl: '',
    },
  });
  useLibraryStore.setState({
    imageList: [cover, member],
    expandedStacks: new Set([key]),
    libraryActivePath: member.path,
    multiSelectedPaths: [member.path],
  });
  toggleStack(key);
  expect(navigate).toHaveBeenCalledWith(cover.path, true);
  expect(useLibraryStore.getState().multiSelectedPaths).toEqual([cover.path]);
  expect(useLibraryStore.getState().expandedStacks.has(key)).toBe(false);
  useUIStore.setState({ activeView: 'library', imageSelectHandler: null });
  useEditorStore.setState({ selectedImage: null });
});

describe('a stack command that waits while its photos get other names', () => {
  const sent = () => vi.mocked(invoke).mock.calls.map(([, args]) => (args as { paths: string[] }).paths);
  afterEach(() => void vi.mocked(invoke).mockReset());

  it('goes to the photos, not to those that get their names, and selects the cover', async () => {
    let answer = (_: unknown) => {};
    vi.mocked(invoke).mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
    vi.mocked(invoke).mockResolvedValue([]);
    const end = startSwap('/photos/a.jpg', '/photos/b.jpg');
    void editStack(['/photos/c.jpg'], 'unstack');
    const done = editStack(['/photos/a.jpg'], 'cover');
    await vi.waitFor(() => expect(sent()).toHaveLength(1));
    end();
    answer([]);
    await done;
    expect(sent()).toEqual([['/photos/c.jpg'], ['/photos/b.jpg']]);
    expect(useLibraryStore.getState().libraryActivePath).toBe('/photos/b.jpg');
  });

  it('holds back only later ones for the same photos', async () => {
    vi.mocked(invoke).mockResolvedValue([]);
    const end = startRename({ '/photos/a.jpg': '/other/a.jpg' });
    const first = editStack(['/photos/a.jpg', '/photos/b.jpg'], 'stack');
    const second = editStack(['/photos/b.jpg'], 'unstack');
    await editStack(['/photos/c.jpg'], 'unstack');
    expect(sent()).toEqual([['/photos/c.jpg']]);
    end();
    await Promise.all([first, second]);
    expect(sent().slice(1)).toEqual([['/other/a.jpg', '/photos/b.jpg'], ['/photos/b.jpg']]);
  });

  it('runs one after the other, also for other photos', async () => {
    let answer = (_: unknown) => {};
    vi.mocked(invoke).mockResolvedValue([]);
    vi.mocked(invoke).mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
    const first = editStack(['/photos/a.jpg', '/photos/b.jpg'], 'stack');
    const second = editStack(['/photos/c.jpg'], 'unstack');
    await new Promise((resume) => setTimeout(resume));
    expect(sent()).toEqual([['/photos/a.jpg', '/photos/b.jpg']]);
    answer([]);
    await Promise.all([first, second]);
    expect(sent().at(-1)).toEqual(['/photos/c.jpg']);
  });

  it('holds back a rename that starts while the photos are being stacked', async () => {
    let answer = (_: unknown) => {};
    vi.mocked(invoke).mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
    const done = editStack(['/photos/a.jpg', '/photos/b.jpg'], 'stack');
    await vi.waitFor(() => expect(sent()).toHaveLength(1));
    const settled: string[] = [];
    const rename = (path: string) => {
      const hold = holdPhotoWrites((covered) => covered === path, [path]);
      void hold.settled.then(() => settled.push(path));
      return hold;
    };
    const holds = [rename('/photos/b.jpg'), rename('/photos/other.jpg')];
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(settled).toEqual(['/photos/other.jpg']);
    answer([]);
    await done;
    await holds[0].settled;
    holds.forEach(({ release }) => release((path) => path));
    // It is over: the next rename has nothing to wait for.
    const next = rename('/photos/a.jpg');
    await next.settled;
    next.release((path) => path);
  });

  it('waits for a rename that runs, and is dropped when the photo is deleted', async () => {
    vi.mocked(invoke).mockResolvedValue([]);
    const end = startRename({ '/photos/a.jpg': '/photos/b.jpg', '/photos/d.jpg': null });
    const done = [editStack(['/photos/a.jpg'], 'unstack'), editStack(['/photos/d.jpg'], 'unstack')];
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(sent()).toEqual([]);
    end();
    await Promise.all(done);
    expect(sent()).toEqual([['/photos/b.jpg']]);
  });
});

it('stacks the other half of a pair only while both are shown as one', async () => {
  const before = { library: useLibraryStore.getState(), settings: useSettingsStore.getState() };
  const images = [image('/photos/pair.raw', 1, 'older'), image('/photos/pair.jpg'), image('/photos/single.jpg')];
  useSettingsStore.setState({ appSettings: { grouping: 'raw' } as AppSettings });
  vi.mocked(invoke).mockResolvedValue([]);
  const stacked = async (imageList: ImageFile[]) => {
    useLibraryStore.setState({ imageList });
    vi.mocked(invoke).mockClear();
    await editStack(['/photos/pair.jpg', '/photos/single.jpg'], 'stack');
    return (vi.mocked(invoke).mock.calls[0][1] as { paths: string[] }).paths.toSorted();
  };
  images[2].group_id = null;
  expect(await stacked(images)).toEqual(['/photos/pair.jpg', '/photos/single.jpg']);
  const together = images.map((photo) => ({ ...photo, stack: null }));
  expect(await stacked(together)).toEqual(['/photos/pair.jpg', '/photos/pair.raw', '/photos/single.jpg']);
  useLibraryStore.setState(before.library, true);
  useSettingsStore.setState(before.settings, true);
});
