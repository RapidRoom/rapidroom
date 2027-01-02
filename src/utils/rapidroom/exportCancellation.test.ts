import { expect, it, vi } from 'vitest';
import { Invokes } from '../../types/invokes';
import { cancelExport, waitForExportSave } from './exportCancellation';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

it('cancels every export that still waits, also after one of them has started', async () => {
  const saves = [1, 2, 3].map(() => Promise.withResolvers<string>());
  const exports = saves.map(({ promise }) => waitForExportSave(promise));
  saves[0].resolve('saved');
  expect(await exports[0]).toBe('saved');
  await cancelExport();
  expect(invoke).not.toHaveBeenCalled();
  expect(await Promise.all(exports.slice(1))).toEqual([undefined, undefined]);
  await cancelExport();
  expect(invoke).toHaveBeenCalledWith(Invokes.CancelExport);
});
