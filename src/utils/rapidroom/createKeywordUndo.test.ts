// @vitest-environment jsdom
// #1321: the undo of a new keyword leaves the photos that got it meanwhile alone.
import { beforeEach, expect, it } from 'vitest';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { createKeyword } from '../libraryOps';
import { forgetLibraryChanges, nextLibraryUndo, undoLibraryChange } from '../libraryUndo';

beforeEach(() => {
  resetTauriMock();
  forgetLibraryChanges();
});

it('undoes a new keyword only while no photo has it', async () => {
  const node = { id: 'dog', name: 'Dog', path: ['Dog'], synonyms: [], flags: {}, count: 0, children: [] };
  const deleted: unknown[] = [];
  mockCommand(Invokes.KeywordCreate, () => ({ id: 'dog', created: true }));
  mockCommand(Invokes.KeywordTree, () => [node]);
  mockCommand(Invokes.KeywordDelete, (args) => void deleted.push(args));
  await createKeyword(null, 'Dog');
  const step = nextLibraryUndo();
  node.count = 3;
  await undoLibraryChange();
  expect(deleted).toEqual([]);
  expect(nextLibraryUndo()).toBe(step);
  node.count = 0;
  await undoLibraryChange();
  expect(deleted).toEqual([{ id: 'dog' }]);
  expect(nextLibraryUndo()).toBeNull();
});
