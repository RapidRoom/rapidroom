import { afterEach, expect, it, vi } from 'vitest';
import { followProjectCopy, followProjectDelete, followProjectMove, followProjectRename } from '../store/useVideoStore';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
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
  ['delete plan', () => planDeleteChoices([photo])],
])('%s waits for the ratings that were asked for before it', async (name, act) => {
  const calls: string[] = [];
  mockCommand('change_files', (args) => {
    calls.push(args?.name as string);
    return name === 'move' ? { moved: {}, error: null } : [];
  });
  mockCommand('plan_delete_choices', () => {
    calls.push('delete plan');
    return [];
  });
  const saves = [1, 2].map((rating) => {
    const saved = Promise.withResolvers<void>();
    enqueueLibraryMetadataWrite({
      paths: [photo],
      values: {},
      apply: () => () => undefined,
      save: () => saved.promise.then(() => void calls.push(`rating ${rating}`)),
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

it('the delete choices are still offered when a rating takes longer to save than the planning may', async () => {
  vi.useFakeTimers();
  mockCommand('plan_delete_choices', () => [{ choice: 'wholeShot', available: true, files: [photo], kept: [] }]);
  enqueueLibraryMetadataWrite({
    paths: [photo],
    values: {},
    apply: () => () => undefined,
    save: () => new Promise((resolve) => setTimeout(resolve, 10_000)),
    onError: vi.fn(),
  });
  const plans = planDeleteChoices([photo]);
  await vi.advanceTimersByTimeAsync(11_000);
  expect(await plans).toHaveLength(1);
  vi.useRealTimers();
});

it('refuses a delete, with nothing done, when a rating hangs on a share', async () => {
  vi.useFakeTimers();
  const deleted = vi.fn();
  mockCommand('change_files', deleted);
  const saved = Promise.withResolvers<void>();
  enqueueLibraryMetadataWrite({
    paths: [photo],
    values: {},
    apply: () => () => undefined,
    save: () => saved.promise,
    onError: vi.fn(),
  });
  const refused = expect(followProjectDelete([photo], change('delete'))).rejects.toThrow('taking too long');
  await vi.advanceTimersByTimeAsync(31_000);
  await refused;
  saved.resolve();
  await vi.runAllTimersAsync();
  vi.useRealTimers();
  expect(deleted).not.toHaveBeenCalled();
});
