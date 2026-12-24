import { afterEach, expect, it, vi } from 'vitest';
import { followProjectCopy, followProjectDelete, followProjectMove, followProjectRename } from '../store/useVideoStore';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { copyFilesWithSummary } from './fileTransfers';
import { planDeleteChoices } from './deleteChoices';
import { enqueueLibraryMetadataWrite } from './libraryMetadataWrites';

vi.mock('react-toastify', () => ({ toast: { error: vi.fn(), success: vi.fn() } }));

afterEach(() => resetTauriMock());

const photo = '/p/IMG_1.ARW';
const change = (name: string) => () => invoke('change_files', { name });

it.each([
  ['rename', () => followProjectRename([photo], () => change('rename')() as Promise<string[]>)],
  [
    'move',
    () => followProjectMove([photo], () => change('move')() as Promise<{ moved: Record<string, string>; error: null }>),
  ],
  ['copy', () => followProjectCopy([photo], change('copy'))],
  ['delete', () => followProjectDelete([photo], change('delete'))],
  ['paste', () => copyFilesWithSummary([photo], '/q')],
  ['delete plan', () => planDeleteChoices([photo])],
])('%s waits for the ratings that were asked for before it', async (name, act) => {
  const calls: string[] = [];
  mockCommand('change_files', (args) => {
    calls.push(args?.name as string);
    return name === 'move' ? { moved: {}, error: null } : [];
  });
  mockCommand(Invokes.CopyFiles, () => {
    calls.push('paste');
    return { completed: 1, renamed: 0, identicalSkipped: 0, failed: 0, errors: [], created: [] };
  });
  mockCommand('plan_delete_choices', () => {
    calls.push('delete plan');
    return [];
  });
  const saves = [1, 2].map((rating) => {
    const saved = Promise.withResolvers<void>();
    enqueueLibraryMetadataWrite({
      apply: () => () => undefined,
      save: () => saved.promise.then(() => calls.push(`rating ${rating}`)),
      onError: vi.fn(),
    });
    return saved;
  });

  const acting = act();
  await new Promise((resolve) => setTimeout(resolve));
  expect(calls).toEqual([]);
  saves.forEach((save) => save.resolve());
  await acting;
  expect(calls).toEqual(['rating 1', 'rating 2', name]);
});

it('refuses a delete, with nothing done, when a rating hangs on a share', async () => {
  vi.useFakeTimers();
  const deleted = vi.fn();
  mockCommand('change_files', deleted);
  const saved = Promise.withResolvers<void>();
  enqueueLibraryMetadataWrite({ apply: () => () => undefined, save: () => saved.promise, onError: vi.fn() });
  const refused = expect(followProjectDelete([photo], change('delete'))).rejects.toThrow('taking too long');
  await vi.advanceTimersByTimeAsync(31_000);
  await refused;
  saved.resolve();
  await vi.runAllTimersAsync();
  vi.useRealTimers();
  expect(deleted).not.toHaveBeenCalled();
});
