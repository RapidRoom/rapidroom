// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import type { SelectedImage } from '../../types/editor';
import { Theme } from '../../types/settings';
import { startRename } from '../../test/renames';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { recordLibraryChange, undoLibraryChange, useLibraryHistory } from '../../utils/libraryUndo';
import { editStack } from '../../utils/photoStacks';
import { noteNewNames } from '../../utils/rapidroom/pendingValues';
import { debouncedSave, debouncedSetHistory, useEditorActions } from '../useEditorActions';
import { useRapidRoomNavigation } from '../useRapidRoomNavigation';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initial = [
  useEditorStore.getState(),
  useLibraryStore.getState(),
  useSettingsStore.getState(),
  useUIStore.getState(),
] as const;
const image = (path: string, isReady = true) =>
  ({ path, width: 6000, height: 4000, isRaw: false, exif: {}, isReady, thumbnailUrl: '' }) as SelectedImage;
let root: Root;
let actions: ReturnType<typeof useEditorActions>;
let click: (path: string) => void;

beforeEach(async () => {
  resetTauriMock();
  useEditorStore.setState(initial[0], true);
  useLibraryStore.setState(initial[1], true);
  useSettingsStore.setState(initial[2], true);
  useUIStore.setState(initial[3], true);
  mockCommand(Invokes.LoadMetadata, (args) => ({
    adjustments: { ...INITIAL_ADJUSTMENTS, exposure: args?.path === '/new.jpg' ? 1.5 : -1 },
  }));
  mockCommand(Invokes.GetDefaultRawLensAdjustments, () => ({}));
  mockCommand(Invokes.GetDefaultAdjustments, () => structuredClone(INITIAL_ADJUSTMENTS));
  useEditorStore.setState({
    selectedImage: image('/old.jpg'),
    adjustments: { ...INITIAL_ADJUSTMENTS, exposure: -1 },
  });
  function Harness() {
    actions = useEditorActions();
    click = useRapidRoomNavigation({
      refs: { transformWrapperRef: { current: null }, selectedImagePathRef: { current: null } },
      getActions: vi.fn(),
    }).beginImageSelection;
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  click('/new.jpg');
});

afterEach(async () => {
  await act(async () => root.unmount());
  debouncedSetHistory.cancel();
  debouncedSave.cancel();
  vi.restoreAllMocks();
});

const copied = () => useEditorStore.getState().copiedAdjustments?.exposure;

it.each(['library', 'editor'] as const)(
  'Ctrl+C right after a click in the %s copies the clicked photo, not the one still open behind it',
  async (activeView) => {
    useUIStore.setState({ activeView });
    await act(async () => {
      const copy = actions.handleCopyAdjustments();
      // The editor session catches up with the click while the copy is still being read.
      useEditorStore.setState({ selectedImage: image('/new.jpg', false) });
      await copy;
    });
    expect(copied()).toBe(1.5);
  },
);

it("reads the clicked photo from disk while the editor still holds the previous photo's recipe", async () => {
  useUIStore.setState({ activeView: 'library' });
  useEditorStore.setState({ selectedImage: image('/new.jpg', false) });
  await act(async () => actions.handleCopyAdjustments());
  expect(copied()).toBe(1.5);
});

it('copies the open photo in the editor after another photo became the cover of its stack', async () => {
  useUIStore.setState({ activeView: 'editor' });
  click('/old.jpg');
  mockCommand(Invokes.EditPhotoStack, () => []);
  await act(async () => editStack(['/new.jpg'], 'cover'));
  await act(async () => actions.handleCopyAdjustments());
  expect(copied()).toBe(-1);
});

it.each([
  ['swaps names with another', { '/new.jpg': '/b.jpg', '/b.jpg': '/new.jpg' }],
  ['gets a new name', { '/new.jpg': '/c.jpg' }],
])('copies the clicked photo when it %s meanwhile', async (_what, names: Record<string, string>) => {
  const files: Record<string, number> = { '/new.jpg': 1.5, '/b.jpg': 0.5 };
  let disk = files;
  mockCommand(Invokes.LoadMetadata, (args) => {
    const exposure = disk[args?.path as string];
    if (exposure === undefined) throw new Error('No such file');
    return { adjustments: { ...INITIAL_ADJUSTMENTS, exposure } };
  });
  useUIStore.setState({ activeView: 'library' });
  const end = startRename(names);
  let copy!: Promise<void>;
  await act(async () => void (copy = actions.handleCopyAdjustments()));
  disk = Object.fromEntries(Object.entries(names).map(([from, to]) => [to, files[from]]));
  await act(async () => {
    end();
    await copy;
  });
  expect(copied()).toBe(1.5);
});

it('copies the defaults of the clicked photo when a rename starts while they are read', async () => {
  let answer: (() => void) | undefined;
  let isRenamed = false;
  const own = () => (isRenamed ? '/b.jpg' : '/new.jpg');
  mockCommand(Invokes.LoadMetadata, () => ({ adjustments: { is_null: true } }));
  mockCommand(Invokes.GetDefaultAdjustments, async (args) => {
    if (!answer) await new Promise<void>((resolve) => (answer = resolve));
    return { adjustments: { ...INITIAL_ADJUSTMENTS, exposure: args?.path === own() ? 1.5 : 0.5 } };
  });
  useUIStore.setState({ activeView: 'library' });
  let copy!: Promise<void>;
  await act(async () => void (copy = actions.handleCopyAdjustments()));
  await vi.waitFor(() => expect(answer).toBeDefined());
  const end = startRename({ '/new.jpg': '/b.jpg', '/b.jpg': '/new.jpg' });
  isRenamed = true;
  answer!();
  await new Promise((resolve) => setTimeout(resolve, 20));
  await act(async () => {
    end();
    await copy;
  });
  expect(copied()).toBe(1.5);
});

/** Copies /new.jpg and stops before the photo has been read. */
const slowCopy = async (failure?: string) => {
  let read!: () => void;
  const isRead = new Promise<void>((resolve) => (read = resolve));
  mockCommand(Invokes.LoadMetadata, async (args) => {
    await isRead;
    if (failure) throw new Error(failure);
    return { adjustments: { ...INITIAL_ADJUSTMENTS, exposure: args?.path === '/new.jpg' ? 1.5 : 0.5 } };
  });
  let copy!: Promise<void>;
  await act(async () => void (copy = actions.handleCopyAdjustments()));
  return () =>
    act(async () => {
      read();
      await copy;
    });
};

describe('a photo selected while a copy still runs', () => {
  const pasted = vi.fn();
  const select = (...paths: string[]) =>
    act(async () => useLibraryStore.setState({ libraryActivePath: paths[0], multiSelectedPaths: paths }));

  beforeEach(async () => {
    pasted.mockClear();
    useLibraryHistory.setState({ past: [], future: [] });
    mockCommand(Invokes.ApplyAdjustmentsToPaths, (args) => {
      pasted(args?.paths, (args?.adjustments as Partial<Adjustments>).exposure);
      return { succeeded: args?.paths, failed: [] };
    });
    useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Dark } });
    // Copied earlier.
    const older = { ...INITIAL_ADJUSTMENTS, exposure: -3 };
    useEditorStore.setState({
      copiedAdjustments: older,
      copiedAdjustmentDefaults: { adjustments: older, defaults: INITIAL_ADJUSTMENTS },
    });
    useUIStore.setState({ activeView: 'library' });
    await select('/new.jpg');
  });

  it('lets an undo take back a paste that still waits, not the step before it', async () => {
    const undo = vi.fn(async () => true);
    recordLibraryChange({ label: 'Rating', undo, redo: undo });
    const finish = await slowCopy();
    await select('/other.jpg');
    await act(async () => actions.handlePasteAdjustments());
    await act(async () => void (await undoLibraryChange()));
    await finish();
    expect(undo).not.toHaveBeenCalled();
    expect(pasted).not.toHaveBeenCalled();
  });

  it('pastes to a photo under the name that it got while the paste waited', async () => {
    const finish = await slowCopy();
    await select('/other.jpg');
    await act(async () => actions.handlePasteAdjustments());
    noteNewNames((path) => (path === '/other.jpg' ? '/renamed.jpg' : path), ['/renamed.jpg']);
    await finish();
    expect(pasted.mock.calls).toEqual([[['/renamed.jpg'], 1.5]]);
  });

  it('does not void the copy', async () => {
    const finish = await slowCopy();
    await select('/b.jpg');
    await finish();
    expect(copied()).toBe(1.5);
  });

  it('gets the new copy with Ctrl+V, also when yet another one is selected or copied before it is done', async () => {
    const finish = await slowCopy();
    await select('/b.jpg');
    await act(async () => actions.handlePasteAdjustments());
    expect(pasted).not.toHaveBeenCalled();
    await select('/c.jpg');
    let second!: Promise<void>;
    await act(async () => void (second = actions.handleCopyAdjustments()));
    await finish();
    await act(async () => second);
    expect(pasted.mock.calls).toEqual([[['/b.jpg'], 1.5]]);
    expect(copied()).toBe(0.5);
  });

  it.each(['/x.jpg', '/renamed.jpg'])(
    'an older paste that still waits does not land on top of a newer one (%s)',
    async (name) => {
      let read!: () => void;
      mockCommand(Invokes.LoadMetadata, async (args) => {
        if (args?.path === '/new.jpg') await new Promise<void>((resolve) => (read = resolve));
        return { adjustments: { ...INITIAL_ADJUSTMENTS, exposure: args?.path === '/new.jpg' ? 1.5 : 0.5 } };
      });
      let first!: Promise<void>;
      await act(async () => void (first = actions.handleCopyAdjustments()));
      await act(async () => actions.handlePasteAdjustments(['/x.jpg', '/y.jpg']));
      await select('/b.jpg');
      await act(async () => actions.handleCopyAdjustments());
      if (name !== '/x.jpg') noteNewNames((path) => (path === '/x.jpg' ? name : path), [name]);
      await act(async () => actions.handlePasteAdjustments([name]));
      await act(async () => {
        read();
        await first;
      });
      expect(pasted.mock.calls).toEqual([
        [[name], 0.5],
        [['/y.jpg'], 1.5],
      ]);
    },
  );

  it('a copy is kept when its photo is left and selected again before it has loaded', async () => {
    let answer!: () => void;
    mockCommand(Invokes.GetDefaultAdjustments, async () => {
      await new Promise<void>((resolve) => (answer = resolve));
      return structuredClone(INITIAL_ADJUSTMENTS);
    });
    useUIStore.setState({ activeView: 'editor' });
    click('/old.jpg');
    let copy!: Promise<void>;
    await act(async () => void (copy = actions.handleCopyAdjustments()));
    await act(async () =>
      useEditorStore.setState({
        selectedImage: image('/old.jpg', false),
        adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 2 },
      }),
    );
    await act(async () => {
      answer();
      await copy;
    });
    expect(copied()).toBe(-1);
  });

  it('a copy from the Editor is what was shown when the key was pressed', async () => {
    let answer!: () => void;
    mockCommand(Invokes.GetDefaultAdjustments, async () => {
      await new Promise<void>((resolve) => (answer = resolve));
      return structuredClone(INITIAL_ADJUSTMENTS);
    });
    useUIStore.setState({ activeView: 'editor' });
    click('/old.jpg');
    let copy!: Promise<void>;
    await act(async () => void (copy = actions.handleCopyAdjustments()));
    await act(async () =>
      useEditorStore.setState({ selectedImage: image('/b.jpg'), adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 2 } }),
    );
    await act(async () => {
      answer();
      await copy;
    });
    expect(copied()).toBe(-1);
  });

  it('a slider moved in the Editor voids the copy, says so and pastes nothing', async () => {
    const info = vi.spyOn(toast, 'info');
    let answer!: () => void;
    mockCommand(Invokes.GetDefaultAdjustments, async () => {
      await new Promise<void>((resolve) => (answer = resolve));
      return structuredClone(INITIAL_ADJUSTMENTS);
    });
    useUIStore.setState({ activeView: 'editor' });
    click('/old.jpg');
    let copy!: Promise<void>;
    await act(async () => void (copy = actions.handleCopyAdjustments()));
    await act(async () => {
      actions.setAdjustments((before) => ({ ...before, exposure: 2 }));
      actions.handlePasteAdjustments(['/b.jpg']);
      answer();
      await copy;
    });
    await act(async () => actions.handlePasteAdjustments(['/b.jpg']));
    expect(copied()).toBeUndefined();
    expect(pasted).not.toHaveBeenCalled();
    expect(info).toHaveBeenCalledTimes(1);
  });

  it('a failed copy says so, and neither the waiting paste nor a later one uses the older copy', async () => {
    const error = vi.spyOn(toast, 'error');
    const finish = await slowCopy('drive gone');
    await select('/b.jpg');
    await act(async () => actions.handlePasteAdjustments());
    await finish();
    await act(async () => actions.handlePasteAdjustments());
    expect(pasted).not.toHaveBeenCalled();
    expect(error).toHaveBeenCalledTimes(1);
    expect(String(error.mock.calls[0][0])).toContain('drive gone');
  });

  it('an older paste stays when the copy for a newer one fails', async () => {
    const reads: Array<(fails: boolean) => void> = [];
    mockCommand(Invokes.LoadMetadata, async () => {
      const fails = await new Promise<boolean>((resolve) => reads.push(resolve));
      if (fails) throw new Error('drive gone');
      return { adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1.5 } };
    });
    const copies: Array<Promise<void>> = [];
    for (let i = 0; i < 2; i++) {
      await act(async () => void copies.push(actions.handleCopyAdjustments()));
      await act(async () => actions.handlePasteAdjustments(['/x.jpg']));
    }
    await act(async () => {
      reads[1](true);
      await copies[1];
    });
    await act(async () => {
      reads[0](false);
      await copies[0];
    });
    expect(pasted.mock.calls).toEqual([[['/x.jpg'], 1.5]]);
    expect(copied()).toBeUndefined();
  });

  it('a waiting paste says so after a second, and a copy that never ends is given up with it', async () => {
    vi.useFakeTimers();
    try {
      const info = vi.spyOn(toast, 'info');
      const finish = await slowCopy();
      await act(async () => actions.handlePasteAdjustments(['/x.jpg']));
      await act(() => vi.advanceTimersByTimeAsync(900));
      expect(info).not.toHaveBeenCalled();
      await act(() => vi.advanceTimersByTimeAsync(200));
      expect(info).toHaveBeenCalledTimes(1);
      await act(() => vi.advanceTimersByTimeAsync(28_800));
      expect(info).toHaveBeenCalledTimes(1);
      await act(() => vi.advanceTimersByTimeAsync(200));
      expect(info).toHaveBeenCalledTimes(2);
      // The drive answers after all.
      await finish();
      await act(async () => actions.handlePasteAdjustments(['/x.jpg']));
      expect(pasted).not.toHaveBeenCalled();
      expect(copied()).toBeUndefined();
      expect(info).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it('a copy reads the defaults again when the settings changed meanwhile', async () => {
    const answers: Array<() => void> = [];
    mockCommand(Invokes.GetDefaultAdjustments, async () => {
      const contrast = answers.length;
      await new Promise<void>((resolve) => answers.push(resolve));
      return { adjustments: { ...INITIAL_ADJUSTMENTS, contrast } };
    });
    let copy!: Promise<void>;
    await act(async () => void (copy = actions.handleCopyAdjustments()));
    await act(async () => {
      useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Light } });
      answers[0]();
    });
    await act(async () => {
      answers[1]();
      await copy;
    });
    expect(useEditorStore.getState().copiedAdjustmentDefaults?.defaults.contrast).toBe(1);
  });
});
