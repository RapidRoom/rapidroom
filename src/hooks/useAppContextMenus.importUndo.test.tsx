// @vitest-environment jsdom
import { createElement, type MouseEvent, type ReactElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { toast } from 'react-toastify';
import { beforeEach, expect, it, vi } from 'vitest';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { editHistory } from '../store/videoIntegration';
import { invoke, mockCommand } from '../test/tauriMock';
import type { SelectedImage } from '../types/editor';
import { Invokes } from '../types/invokes';
import type { Option } from '../types/ui';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../utils/adjustments';
import type { BatchMark } from '../utils/autoSyncBatch';
import { debouncedSave, markEditorDraftLoaded, waitForPendingEditorSaves } from '../utils/editorAutosave';
import { nextLibraryUndo, redoLibraryChange, undoLibraryChange, useLibraryHistory } from '../utils/libraryUndo';
import { useSavedHistoryStore } from '../utils/savedHistory';

// #1184: what an import of Lightroom settings replaced can be brought back.

const mocks = vi.hoisted(() => ({ menu: vi.fn(), open: vi.fn() }));
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: mocks.menu }) }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: mocks.open }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), {
    warn: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
    warning: vi.fn(),
    dismiss: vi.fn(),
    update: vi.fn(),
    loading: vi.fn(() => 'progress'),
    isActive: () => false,
  }),
}));

const [path, other] = ['/photos/a.NEF', '/photos/b.NEF'];
const mask = { id: 'm1', name: 'Sky', visible: true, adjustments: {}, subMasks: [] };
const before = {
  ...structuredClone(INITIAL_ADJUSTMENTS),
  exposure: 0.75,
  crop: { x: 1, y: 2, width: 30, height: 20, unit: 'px' },
  lensModel: '24-70',
  masks: [mask],
} as unknown as Adjustments;
const imported = { ...structuredClone(before), exposure: 1.25, masks: [] } as Adjustments;

const event = { preventDefault: vi.fn(), stopPropagation: vi.fn(), clientX: 1, clientY: 1 };
const refreshImageList = vi.fn(async () => {});

async function clickImport(folder = false) {
  let actions!: ReturnType<typeof useAppContextMenus>;
  const Probe = () => {
    actions = useAppContextMenus({ refreshImageList } as unknown as UseAppContextMenusProps);
    return null;
  };
  renderToStaticMarkup(createElement(Probe));
  const click = event as unknown as MouseEvent<HTMLElement>;
  if (folder) actions.handleFolderTreeContextMenu(click, '/photos');
  else actions.handleEditorContextMenu(click);
  const options = mocks.menu.mock.calls.at(-1)![2] as Option[];
  const label = folder ? 'contextMenus.folders.importMatchingXmpSidecars' : 'contextMenus.editor.importXmpAdjustments';
  await options.find((option) => option.label === label)!.onClick!();
}

const sent = (command: string) =>
  invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args as Record<string, unknown>);
const offered = () =>
  vi
    .mocked(toast)
    .mock.calls.map(
      ([content]) => (content as ReactElement<{ message: string; action: string; onAction(): void }>).props,
    );
const editor = () => useEditorStore.getState();

let file: Adjustments;
let changed = 1;
beforeEach(() => {
  vi.clearAllMocks();
  invoke.mockClear();
  file = before;
  changed = 1;
  useLibraryHistory.setState({ past: [], future: [] });
  useLibraryStore.setState({ cardBrowseRoot: null, libraryActivePath: null, currentFolderPath: '/x', imageList: [] });
  useUIStore.setState({ activeView: 'editor' });
  const selectedImage = { path, exif: {}, height: 100, width: 100, isRaw: true, isReady: true, thumbnailUrl: '' };
  useEditorStore.setState({ selectedImage: selectedImage as unknown as SelectedImage });
  editor().resetHistory(INITIAL_ADJUSTMENTS, path);
  editor().setEditor({ adjustments: before });
  editor().pushHistory(before, 'Mask');
  markEditorDraftLoaded(path, before);
  const importIt = () => {
    file = imported;
    return { adjustments: imported, adjustmentsApplied: true, alreadyApplied: false, draftPreserved: false };
  };
  mockCommand(Invokes.ImportXmpAdjustmentsForImage, importIt);
  mockCommand(Invokes.ImportMatchingXmpSidecarsInFolder, () => {
    importIt();
    return {
      matched: 2,
      imported: 2,
      unchanged: 0,
      skipped: 0,
      failed: 0,
      failures: [],
      importedPaths: [path, other],
      adjustmentsImportedPaths: [path, other],
      alreadyAppliedPaths: [],
      preservedDraftPaths: [],
      unchangedPaths: [],
      notTransferred: [],
    };
  });
  mockCommand('count_batch_edits', () => ({ count: changed, isTooLarge: false }));
  mockCommand('swap_batch_edits', (args) => {
    file = args?.undo ? before : imported;
    return { restored: [path], skipped: 0, failed: [] };
  });
  mockCommand(Invokes.LoadMetadata, () => ({ adjustments: file }));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
});

it('adds one Editor step, and Undo and Redo bring back both sides with stars and keywords', async () => {
  await clickImport();
  expect(editor().historyLabels.slice(1)).toEqual(['Mask', 'Import XMP Adjustments']);
  expect(editor().history[1]).toBe(before);
  expect(editor().adjustments.exposure).toBe(1.25);
  expect(editor().adjustments.masks).toEqual([]);
  const [{ batches }] = sent(Invokes.ImportXmpAdjustmentsForImage) as [{ batches: BatchMark[] }];

  // The Library's step has the stars and keywords too, so the Editor's Undo key takes it.
  editHistory().undo();
  await vi.waitFor(() => expect(editor().adjustments).toBe(before));
  expect(sent('swap_batch_edits')).toEqual([{ ids: [batches[0].id], undo: true }]);
  expect(editor().historyIndex).toBe(1);
  await vi.waitFor(() => expect(useLibraryHistory.getState().future).toHaveLength(1));

  editHistory().redo();
  await vi.waitFor(() => expect(editor().adjustments.exposure).toBe(1.25));
  expect(sent('swap_batch_edits')[1]).toEqual({ ids: [batches[0].id], undo: false });
  expect(editor().historyIndex).toBe(2);
  expect(sent(Invokes.SaveMetadataAndUpdateThumbnail)).toEqual([]);
});

it('offers Undo in the message after the import', async () => {
  await clickImport();
  const [offer] = offered();
  expect(offer.message).toBe('contextMenus.toasts.importedXmpAdjustments');
  expect(toast.success).not.toHaveBeenCalled();
  offer.onAction();
  await vi.waitFor(() => expect(editor().adjustments).toBe(before));
});

it('can undo an import that failed after it had changed the photo', async () => {
  mockCommand(Invokes.ImportXmpAdjustmentsForImage, () => {
    file = imported;
    throw new Error('No space left on device');
  });
  const draft = { ...before, contrast: 20 };
  editor().setEditor({ adjustments: draft });
  editor().pushHistory(draft, 'Contrast');
  await clickImport();
  expect(toast.error).toHaveBeenCalledWith('contextMenus.toasts.failedImportXmpAdjustments');
  expect(nextLibraryUndo()).not.toBeNull();
  // The Editor shows what the file holds.
  expect(editor().adjustments.exposure).toBe(1.25);
  const [offer] = offered();
  offer.onAction();
  await vi.waitFor(() => expect(editor().adjustments).toBe(draft));
});

it('does not save the earlier draft over an import that failed late, also when another photo is open by then', async () => {
  mockCommand(Invokes.ImportXmpAdjustmentsForImage, () => {
    file = imported;
    throw new Error('No space left on device');
  });
  mockCommand(Invokes.LoadMetadata, () => {
    useEditorStore.setState(({ selectedImage }) => ({ selectedImage: { ...selectedImage!, path: other } }));
    return { adjustments: file };
  });
  const draft = { ...before, contrast: 20 };
  editor().setEditor({ adjustments: draft });
  debouncedSave(path, draft);
  await clickImport();
  debouncedSave.flush();
  await waitForPendingEditorSaves();
  expect(sent(Invokes.SaveMetadataAndUpdateThumbnail).filter((save) => save.path === path)).toEqual([]);
});

it('still offers Undo when the photo cannot be read after an import that failed', async () => {
  mockCommand(Invokes.ImportXmpAdjustmentsForImage, () => {
    throw new Error('Host is down');
  });
  mockCommand(Invokes.LoadMetadata, () => {
    throw new Error('Host is down');
  });
  await clickImport();
  expect(offered()).toHaveLength(1);
});

it('can undo the import of a folder when the open photo cannot be read after it', async () => {
  mockCommand(Invokes.LoadMetadata, () => {
    throw new Error('Host is down');
  });
  await clickImport(true);
  expect(nextLibraryUndo()).not.toBeNull();
});

it('makes one step for all photos of a folder', async () => {
  changed = 2;
  await clickImport(true);
  expect(useLibraryHistory.getState().past).toHaveLength(1);
  expect(offered()[0].message).toBe('contextMenus.toasts.importedMatchingXmpSidecars');
  expect(toast.dismiss).toHaveBeenCalledWith('progress');
  expect(editor().historyLabels.at(-1)).toBe('Import XMP Adjustments');
  await undoLibraryChange();
  expect(editor().adjustments).toBe(before);
  expect(editor().historyIndex).toBe(1);
  await redoLibraryChange();
  expect(editor().adjustments.exposure).toBe(1.25);
  expect(editor().historyIndex).toBe(2);
});

it('undoes an import that gave only stars or keywords without touching the edit', async () => {
  const metadataOnly = { adjustments: before, adjustmentsApplied: false, alreadyApplied: false, draftPreserved: true };
  mockCommand(Invokes.ImportXmpAdjustmentsForImage, () => metadataOnly);
  mockCommand('swap_batch_edits', () => ({ restored: [], valuesOnly: 1, skipped: 0, failed: [] }));
  await clickImport();
  expect(editor().history).toHaveLength(2);
  expect(offered()[0].message).toBe('contextMenus.xmpImportReport.metadataOnly');
  await undoLibraryChange();
  expect(editor().adjustments).toBe(before);
  // The step can be redone.
  expect(useLibraryHistory.getState().future).toHaveLength(1);
});

it('an import that changed nothing or was cancelled leaves Undo and Redo as they were', async () => {
  const change = { label: 'Rate', undo: async () => true, redo: async () => true };
  useLibraryHistory.setState({ past: [], future: [{ change, at: 1, undoneAt: 2 }] });
  changed = 0;
  await clickImport();
  expect(nextLibraryUndo()).toBeNull();
  expect(toast.success).toHaveBeenCalledWith('contextMenus.toasts.importedXmpAdjustments');
  mockCommand(Invokes.ImportXmpAdjustmentsForImage, () => {
    throw new Error('No matching XMP sidecar');
  });
  mocks.open.mockResolvedValue(null);
  await clickImport();
  expect(nextLibraryUndo()).toBeNull();
  expect(useLibraryHistory.getState().future).toHaveLength(1);
});

it('sends an edit that is not saved yet with its History, and a saved one without', async () => {
  await clickImport();
  expect(sent(Invokes.ImportXmpAdjustmentsForImage)[0].unsavedDraft).toBeUndefined();
  const draft = { ...editor().adjustments, contrast: 20 };
  editor().setEditor({ adjustments: draft });
  editor().pushHistory(draft, 'Contrast');
  useSavedHistoryStore.setState({ path, writable: true, snapshots: [], stepIds: [], compacted: 0 });
  await clickImport();
  const request = sent(Invokes.ImportXmpAdjustmentsForImage)[1];
  expect(request.pendingAdjustments).toBe(draft);
  const { history } = request.unsavedDraft as { history: { steps: { label: string }[]; currentStepId: string } };
  expect(history.steps.map((step) => step.label).slice(1)).toEqual(['Mask', 'Import XMP Adjustments', 'Contrast']);
  expect(editor().historyLabels.slice(1)).toEqual([
    'Mask',
    'Import XMP Adjustments',
    'Contrast',
    'Import XMP Adjustments',
  ]);
});
