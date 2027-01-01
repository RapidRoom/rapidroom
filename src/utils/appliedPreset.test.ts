import { beforeEach, expect, it } from 'vitest';
import { invoke, mockCommand } from '../test/tauriMock';
import { INITIAL_ADJUSTMENTS } from './adjustments';
import { rememberAppliedPreset } from './appliedPreset';
import { holdPhotoWrites, pausePhotoWrites } from './photoWriteQueue';

const style = { id: 'warm', name: 'Warm' };
const savedTo = () =>
  invoke.mock.calls
    .filter(([name]) => name === 'save_applied_preset')
    .map(([, args]) => (args as { path: string }).path);

beforeEach(() => {
  invoke.mockClear();
  mockCommand('save_applied_preset', () => null);
});
const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

const rename = (names: Record<string, string | null>) => {
  const given = Object.keys(names);
  const { release } = holdPhotoWrites((path) => path in names, given);
  const named = Object.values(names).filter((name) => name !== null);
  return () => release((path) => (path in names ? names[path] : path), named);
};

it('writes a Style to its own photo when a rename ends before the write and gives the name to another', async () => {
  const end = rename({ '/a.NEF': '/b.NEF', '/b.NEF': '/a.NEF' });
  const saved = rememberAppliedPreset('/a.NEF', style, 100, { ...INITIAL_ADJUSTMENTS });
  await wait(50);
  end();
  await saved;
  expect(savedTo()).toEqual(['/b.NEF']);
});

it('writes no Style for a photo that was deleted before the write', async () => {
  const end = rename({ '/gone.NEF': null });
  const saved = rememberAppliedPreset('/gone.NEF', style, 100, { ...INITIAL_ADJUSTMENTS });
  await wait(50);
  end();
  await saved;
  expect(savedTo()).toEqual([]);
});

it('keeps the Style of a photo that was renamed while an import took its edit', async () => {
  const resume = pausePhotoWrites();
  const end = rename({ '/old.NEF': '/new.NEF' });
  const saved = rememberAppliedPreset('/old.NEF', style, 100, { ...INITIAL_ADJUSTMENTS });
  await wait(50);
  end();
  await wait(300);
  resume(() => false);
  await saved;
  expect(savedTo()).toEqual(['/new.NEF']);
});
