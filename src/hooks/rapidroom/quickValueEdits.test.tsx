// @vitest-environment jsdom
// Keywords and texts are saved beside the window's own work: the next key can come before they are in the files.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from 'vitest';
import IptcEditor from '../../components/panel/right/IptcEditor';
import { useLibraryStore } from '../../store/useLibraryStore';
import { paintKeyword, toggleKeyword, useOrganizeStore } from '../../store/useOrganizeStore';
import { useUIStore } from '../../store/useUIStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import type { ImageFile } from '../../types/library';
import {
  forgetLibraryChanges,
  nextLibraryRedo,
  nextLibraryUndo,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
  whileUndoWaits,
} from '../../utils/libraryUndo';
import { setPhotoFlags } from '../../utils/libraryOps';
import { startBatchEdit } from '../../utils/rapidroom/batchEdits';
import { holdAction, waitingActionsDone } from '../../utils/rapidroom/pendingValues';
import { placePhotos, setLocation } from '../../utils/rapidroom/photoLocations';

vi.mock('i18next', () => ({ default: { t: (key: string) => key, language: 'en' } }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { isActive: () => false, error: vi.fn(), info: vi.fn(), warning: vi.fn() }),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PHOTO = '/a.raw';
const SEA = ['Sea'];
let keywords: string[];
let title: string;
/** The commands that still write, in the order they came. Side by side, a later one could be done first. */
let writing: Array<() => void>;
const earlier = vi.fn(async () => {});

const slow = (write: (args: Record<string, unknown>) => void) => (args?: Record<string, unknown>) =>
  new Promise((done, fail) =>
    writing.push(() => {
      if (isFull) return fail(new Error('No space left on device'));
      write(args!);
      done([]);
    }),
  );
let isFull = false;
const rest = () => act(async () => void (await new Promise((done) => setTimeout(done, 5))));
const finishAll = async () => {
  for (await rest(); writing.length > 0; await rest()) writing.pop()!();
};
const shown = () => useLibraryStore.getState().imageList[0].keywords;
const press = (key: () => unknown) => act(async () => void key());

beforeEach(() => {
  resetTauriMock();
  forgetLibraryChanges();
  earlier.mockClear();
  vi.mocked(toast.info).mockClear();
  keywords = [];
  title = 'Old';
  writing = [];
  isFull = false;
  mockCommand(
    Invokes.AddKeywordsForPaths,
    slow((args) => keywords.push(...(args.keywords as string[][]).map(([name]) => name))),
  );
  mockCommand(
    Invokes.RemoveKeywordsForPaths,
    slow((args) => (keywords = keywords.filter((name) => !(args.keywords as string[][]).flat().includes(name)))),
  );
  mockCommand(
    Invokes.SetMetaForPaths,
    slow((args) => (title = (args.patch as { title: string }).title)),
  );
  mockCommand(Invokes.LoadMetaForPaths, () => ({ metas: { [PHOTO]: { title } }, unread: [] }));
  useLibraryStore.setState({
    imageList: [{ path: PHOTO, tags: [], keywords: [], from_ai: [], group_id: null } as unknown as ImageFile],
    multiSelectedPaths: [PHOTO],
  });
  recordLibraryChange({ label: 'earlier', undo: earlier, redo: async () => {} }, Date.now() - 1000);
});

it('the same keyword key twice gives the keyword and takes it away again', async () => {
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await finishAll();
  expect([keywords, shown()]).toEqual([[], []]);
  await press(() => undoLibraryChange());
  await finishAll();
  expect([keywords, shown()]).toEqual([['Sea'], [SEA]]);
});

it('Ctrl+Z while a keyword is saved takes that keyword back, not the step before', async () => {
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  await finishAll();
  expect([keywords, shown()]).toEqual([[], []]);
  expect(earlier).not.toHaveBeenCalled();
  await press(() => redoLibraryChange());
  await finishAll();
  expect(keywords).toEqual(['Sea']);
});

it('undoes a keyword removal even if a paste to other photos follows the key before the save finishes', async () => {
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await finishAll();
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  const paste = startBatchEdit('paste', ['/b.raw', '/c.raw'])!;
  await finishAll();
  expect([keywords, shown()]).toEqual([['Sea'], [SEA]]);
  expect(nextLibraryUndo()).toBe(paste.change);
  expect(nextLibraryRedo()).toBeNull();
  expect(earlier).not.toHaveBeenCalled();
});

it('keeps a failed undo below a paste so the user can try again in order', async () => {
  vi.spyOn(console, 'error').mockImplementation(() => {});
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  const paste = startBatchEdit('paste', ['/b.raw'])!;
  writing.shift()!();
  await rest();
  isFull = true;
  await finishAll();
  expect(keywords).toEqual(['Sea']);
  expect(useLibraryHistory.getState().past.map(({ change }) => change.label)).toEqual([
    'earlier',
    'library.navigator.actions.assignKeyword',
    paste.change.label,
  ]);
  expect(nextLibraryRedo()).toBeNull();
  expect(toast.info).toHaveBeenCalledWith('library.navigator.undo.interrupted');
});

it('reports when a later step may affect the same photos and keeps both steps', async () => {
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  const paste = startBatchEdit('paste', [PHOTO])!;
  await finishAll();
  expect(toast.info).toHaveBeenCalledWith('library.navigator.undo.interrupted');
  expect(keywords).toEqual(['Sea']);
  expect(nextLibraryUndo()).toBe(paste.change);
  expect(nextLibraryRedo()).toBeNull();
});

it('takes a second Undo and Redo in order behind the saving keyword', async () => {
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  await press(() => undoLibraryChange());
  await press(() => redoLibraryChange());
  await finishAll();
  expect(keywords).toEqual([]);
  expect(earlier).toHaveBeenCalledOnce();
  expect(nextLibraryUndo()?.label).toBe('earlier');
  await press(() => redoLibraryChange());
  await finishAll();
  expect(keywords).toEqual(['Sea']);
});

const listBoth = () =>
  useLibraryStore.setState({
    imageList: [PHOTO, '/b.raw'].map(
      (path) => ({ path, tags: [], keywords: [], from_ai: [], group_id: null }) as unknown as ImageFile,
    ),
  });

it('takes the painted keyword back while the next photo of the same painting is saved', async () => {
  listBoth();
  useOrganizeStore.setState({ painter: SEA });
  onTestFinished(() => useOrganizeStore.setState({ painter: null }));
  await press(() => paintKeyword(PHOTO));
  await finishAll();
  await press(() => paintKeyword('/b.raw'));
  await press(() => undoLibraryChange());
  await finishAll();
  expect(useLibraryStore.getState().imageList.map((image) => image.keywords)).toEqual([[], []]);
  expect(toast.info).not.toHaveBeenCalled();
  expect(earlier).not.toHaveBeenCalled();
});

it('a second Ctrl+Z that waits says so when a keyword is given, and leaves that keyword alone', async () => {
  listBoth();
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await finishAll();
  await press(() => undoLibraryChange());
  await press(() => undoLibraryChange());
  await press(() => toggleKeyword(['Sky'], ['/b.raw']));
  await finishAll();
  expect(keywords).toEqual(['Sky']);
  expect(toast.info).toHaveBeenCalledExactlyOnceWith('library.navigator.undo.interrupted');
  expect(earlier).not.toHaveBeenCalled();
});

it('a second Ctrl+Z behind a keyword takes the step before, not a rename that was given after it', async () => {
  const takenBack = vi.fn(async () => {});
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  await press(() => undoLibraryChange());
  const rename = whileUndoWaits(async (at) =>
    recordLibraryChange({ label: 'rename', movesFiles: true, undo: takenBack, redo: async () => {} }, at),
  );
  await finishAll();
  await act(() => rename);
  expect([keywords, earlier.mock.calls.length, takenBack.mock.calls.length]).toEqual([[], 1, 0]);
});

it.each([
  ['editor', 0],
  ['library', 1],
] as const)('a second Ctrl+Z behind a keyword in the %s: a rename before it', async (activeView, count) => {
  const shownBefore = useUIStore.getState().activeView;
  onTestFinished(() => useUIStore.setState({ activeView: shownBefore }));
  useUIStore.setState({ activeView });
  const takenBack = vi.fn(async () => {});
  recordLibraryChange({ label: 'rename', movesFiles: true, undo: takenBack, redo: async () => {} });
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  await press(() => undoLibraryChange());
  await finishAll();
  expect([keywords, takenBack.mock.calls.length]).toEqual([[], count]);
  expect(toast.info).toHaveBeenCalledTimes(1 - count);
});

it('Ctrl+Z while a keyword is saved leaves a star alone that is given after the key, and says so (#1375)', async () => {
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  await rest();
  // It waits for its turn.
  const star = holdAction();
  await finishAll();
  expect([keywords, star.end()]).toEqual([['Sea'], true]);
  expect(toast.info).toHaveBeenCalledExactlyOnceWith('library.navigator.undo.interrupted');
  expect(earlier).not.toHaveBeenCalled();
});

it('Ctrl+Z three times takes back a keyword that waits, the one that is saved and then the step before', async () => {
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => toggleKeyword(['Sky'], [PHOTO]));
  await press(() => undoLibraryChange());
  await press(() => undoLibraryChange());
  await press(() => undoLibraryChange());
  await finishAll();
  expect([keywords, shown()]).toEqual([[], []]);
  expect(earlier).toHaveBeenCalledTimes(1);
});

it('Ctrl+Z while a keyword is saved that then can not be saved leaves the step before', async () => {
  vi.spyOn(console, 'error').mockImplementation(() => {});
  isFull = true;
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  await finishAll();
  expect(keywords).toEqual([]);
  expect(earlier).not.toHaveBeenCalled();
  expect(nextLibraryUndo()?.label).toBe('earlier');
});

it('Ctrl+Z while a keyword is saved and a rename still runs takes the keyword back first, then the rename', async () => {
  const takenBack = vi.fn(async () => {});
  let end = () => {};
  const renamed = new Promise<void>((resolve) => (end = resolve));
  const rename = whileUndoWaits(async (at) => {
    await renamed;
    recordLibraryChange({ label: 'rename', movesFiles: true, undo: takenBack, redo: async () => {} }, at);
  });
  await rest();
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => undoLibraryChange());
  end();
  await act(() => rename);
  await finishAll();
  expect([keywords, takenBack.mock.calls.length]).toEqual([[], 0]);
  await press(() => undoLibraryChange());
  await finishAll();
  expect([takenBack.mock.calls.length, earlier.mock.calls.length]).toEqual([1, 0]);
});

it.each([
  ['a location', () => setLocation({ lat: 1, lon: 2 }, [PHOTO]), Invokes.SetLocationForPaths, Invokes.RestorePlaces],
  [
    'a place from a phone photo',
    () => placePhotos(new Map([[PHOTO, { gps: { lat: 1, lon: 2 }, seen: { gps: null, removed: false } }]])),
    Invokes.PlacePhotos,
    Invokes.RestorePlaces,
  ],
  [
    '"Keep" in a list',
    () => setPhotoFlags([{ path: PHOTO, flag: 'pick' as never }], 'Keep'),
    Invokes.SetFlagForPaths,
    Invokes.SetFlagForPaths,
  ],
])('Ctrl+Z while %s is saved takes that back, not the step before', async (_, give, command, back) => {
  const sent: string[] = [];
  const answer = (name: string) => async (args?: Record<string, unknown>) => {
    await slow(() => sent.push(name))(args);
    const before = { [PHOTO]: { gps: null, removed: false } };
    if (name === Invokes.PlacePhotos) return { before, after: before, changed: [], unsaved: [] };
    if (name === Invokes.RestorePlaces) return { restored: [PHOTO], changed: [], unsaved: [] };
    return name === Invokes.SetLocationForPaths
      ? { [PHOTO]: { from: { gps: args?.gps, removed: false }, to: before[PHOTO] } }
      : [];
  };
  mockCommand(command, answer(command));
  mockCommand(back, answer(back));
  await press(give);
  await press(() => undoLibraryChange());
  await finishAll();
  expect(sent).toEqual([command, back]);
  expect(earlier).not.toHaveBeenCalled();
});

it('of two locations, the one given last stays', async () => {
  const sent: unknown[] = [];
  mockCommand(Invokes.SetLocationForPaths, async (args) => {
    await slow(({ gps }) => sent.push((gps as { lat: number }).lat))(args);
    return { [PHOTO]: { from: { gps: args?.gps, removed: false }, to: { gps: null, removed: false } } };
  });
  await press(() => setLocation({ lat: 1, lon: 2 }, [PHOTO]));
  await press(() => setLocation({ lat: 3, lon: 4 }, [PHOTO]));
  await finishAll();
  expect(sent).toEqual([1, 3]);
});

it('closing the app waits for a keyword that waits for another one', async () => {
  await press(() => toggleKeyword(SEA, [PHOTO]));
  await press(() => toggleKeyword(['Sky'], [PHOTO]));
  const closed = waitingActionsDone().then(() => [...keywords]);
  await finishAll();
  expect(await closed).toEqual(['Sea', 'Sky']);
});

it('of two titles, the one typed last stays, and Undo brings the first one back', async () => {
  const host = document.body.appendChild(document.createElement('div'));
  const root: Root = createRoot(host);
  mounted = root;
  await act(async () => root.render(createElement(IptcEditor, { targetPaths: [PHOTO] })));
  const input = host.querySelector('input')!;
  const enter = async (text: string) => {
    await act(async () => {
      input.focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => input.blur());
  };
  await enter('Harbour');
  await enter('Bridge');
  await finishAll();
  expect([title, input.value]).toEqual(['Bridge', 'Bridge']);
  await press(() => undoLibraryChange());
  await finishAll();
  expect([title, input.value]).toEqual(['Harbour', 'Harbour']);
});

let mounted: Root | undefined;
afterEach(async () => {
  await act(async () => mounted?.unmount());
  mounted = undefined;
  vi.restoreAllMocks();
});
