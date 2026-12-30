// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { INITIAL_ADJUSTMENTS } from '../adjustments';
import { useEditorStore } from '../../store/useEditorStore';
import { photoEditHistory } from '../../store/videoIntegration';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import type { SelectedImage } from '../../types/editor';
import type { ImageFile } from '../../types/library';
import { runWhenRead } from './pendingValues';
import {
  forgetLibraryChanges,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
} from '../libraryUndo';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue([]) }));
vi.mock('i18next', () => ({ default: { t: (key: string) => key, language: 'en' } }));
vi.mock('react-toastify', () => {
  const toast = Object.assign(vi.fn(), {
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
    warning: vi.fn(),
    dismiss: vi.fn(),
    isActive: () => false,
  });
  return { toast };
});

const initialEditor = useEditorStore.getState();
const initialUi = useUIStore.getState();
let written: string[];
let writes: Array<(ok?: boolean) => void>;

// A step that lasts until the test lets its write finish, as on a slow folder.
const record = (label: string) => {
  const write = (what: string) => () =>
    new Promise((done) => {
      writes.push((ok = true) => {
        written.push(`${what} ${label}`);
        done(ok);
      });
    });
  recordLibraryChange({ label, undo: write('undo'), redo: write('redo') });
};

const finishWrites = async () => {
  while (writes.length > 0) {
    writes.shift()!();
    await vi.advanceTimersByTimeAsync(0);
  }
};

beforeEach(() => {
  vi.useFakeTimers();
  written = [];
  writes = [];
  forgetLibraryChanges();
  useEditorStore.setState(initialEditor, true);
  useUIStore.setState(initialUi, true);
});

afterEach(async () => {
  await finishWrites();
  vi.useRealTimers();
});

it('carries out undo and redo pressed during a slow write, one at a time and in the order pressed', async () => {
  ['a', 'b', 'c'].forEach(record);
  void undoLibraryChange();
  void undoLibraryChange();
  void redoLibraryChange();
  void undoLibraryChange();
  expect(writes).toHaveLength(1);
  await finishWrites();
  expect(written).toEqual(['undo c', 'undo b', 'redo b', 'undo b']);
});

it('keeps only a few presses of a held key', async () => {
  Array.from({ length: 20 }, (_, index) => `${index}`).forEach(record);
  for (let press = 0; press < 50; press++) void undoLibraryChange();
  await finishWrites();
  expect(written).toHaveLength(4);
});

it('drops the waiting presses when a step fails or the user changes something new', async () => {
  ['a', 'b', 'c'].forEach(record);
  void undoLibraryChange();
  void undoLibraryChange();
  writes.shift()!(false);
  await vi.advanceTimersByTimeAsync(0);
  expect(writes).toHaveLength(0);
  expect(useLibraryHistory.getState().past).toHaveLength(3);

  void undoLibraryChange();
  void undoLibraryChange();
  record('d');
  await finishWrites();
  expect(useLibraryHistory.getState().past.map(({ change }) => change.label)).toEqual(['a', 'b', 'd']);
});

const editExposure = () => {
  useEditorStore.setState({ selectedImage: { path: '/a.jpg', isReady: true } as SelectedImage });
  useEditorStore.getState().resetHistory(structuredClone(INITIAL_ADJUSTMENTS), '/a.jpg');
  const edited = { ...INITIAL_ADJUSTMENTS, exposure: 0.7 };
  useEditorStore.getState().setEditor({ adjustments: edited });
  useEditorStore.getState().pushHistory(edited);
  vi.advanceTimersByTime(10);
};
const exposure = () => useEditorStore.getState().adjustments.exposure;

it("picks the editor's or the library's step when the press is carried out", async () => {
  editExposure();
  record('paste');
  photoEditHistory().undo();
  expect(photoEditHistory().canUndo).toBe(true);
  photoEditHistory().undo();
  expect(exposure()).toBe(0.7);
  await finishWrites();
  expect(written).toEqual(['undo paste']);
  expect(exposure()).toBe(0);
});

it.each(['another photo', 'a newer edit', 'the other view', 'a photo that loads again'])(
  'does not carry out a waiting editor undo on %s',
  async (meanwhile) => {
    editExposure();
    record('paste');
    photoEditHistory().undo();
    photoEditHistory().undo();
    vi.advanceTimersByTime(10);
    if (meanwhile === 'another photo')
      useEditorStore.setState({ selectedImage: { path: '/b.jpg', isReady: true } as SelectedImage });
    else if (meanwhile === 'the other view') useUIStore.setState({ activeView: 'editor' });
    else if (meanwhile === 'a photo that loads again') {
      useEditorStore.getState().stashHistory();
      useEditorStore.setState({ selectedImage: { path: '/a.jpg', isReady: false } as SelectedImage });
    } else {
      const edited = { ...INITIAL_ADJUSTMENTS, exposure: 2 };
      useEditorStore.getState().setEditor({ adjustments: edited });
      useEditorStore.getState().pushHistory(edited);
    }
    const before = exposure();
    await finishWrites();
    expect(exposure()).toBe(before);
  },
);

it('does not drop a newer rating that still waits for its values', async () => {
  ['a', 'b'].forEach(record);
  void undoLibraryChange();
  void undoLibraryChange();
  const rate = vi.fn();
  let answer = (_: ImageFile[]) => {};
  vi.mocked(invoke).mockReturnValueOnce(new Promise((done) => (answer = done)));
  useLibraryStore.setState({ imageList: [{ path: '/slow.jpg', is_pending: true } as ImageFile] });
  runWhenRead(['/slow.jpg'], rate);
  await finishWrites();
  answer([{ path: '/slow.jpg' } as ImageFile]);
  await vi.advanceTimersByTimeAsync(0);
  expect(written).toEqual(['undo b']);
  expect(rate).toHaveBeenCalledOnce();
});

it('lets the editor undo its own steps while a library step hangs, and forgets the presses behind it', async () => {
  ['a', 'b'].forEach(record);
  void undoLibraryChange();
  void undoLibraryChange();
  vi.advanceTimersByTime(11_000);
  editExposure();
  photoEditHistory().undo();
  expect(exposure()).toBe(0);
  await finishWrites();
  expect(written).toEqual(['undo b']);
});
