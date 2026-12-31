import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const reads: Array<{ path: string; done(bytes: ArrayBuffer | null): void }> = [];
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (_command: string, { path }: { path: string }) =>
    new Promise((resolve) => reads.push({ path, done: resolve })),
}));

import { CardPreviews } from './cardPreviews';

const revoked: string[] = [];
beforeEach(() => {
  reads.length = 0;
  revoked.length = 0;
  let count = 0;
  vi.stubGlobal('URL', {
    createObjectURL: () => `blob:${++count}`,
    revokeObjectURL: (url: string) => revoked.push(url),
  });
});
afterEach(() => vi.unstubAllGlobals());

const settle = () => new Promise((resolve) => setTimeout(resolve));
const paths = () => reads.map((read) => read.path);

it('reads few files at once and skips those that scrolled away before their turn', async () => {
  const previews = new CardPreviews(2);
  const show = vi.fn();
  previews.request('a', show);
  previews.request('b', show);
  const leaveC = previews.request('c', show);
  previews.request('d', show);
  expect(paths()).toEqual(['a', 'b']);

  leaveC();
  reads[0].done(new ArrayBuffer(1));
  await settle();
  expect(paths()).toEqual(['a', 'b', 'd']);
  expect(show.mock.calls).toEqual([['blob:1']]);
});

it('gives a file that comes back while it is read its picture, without a second read', async () => {
  const previews = new CardPreviews();
  const gone = vi.fn();
  previews.request('a', gone)();
  const back = vi.fn();
  previews.request('a', back);
  reads[0].done(new ArrayBuffer(1));
  await settle();
  expect(paths()).toEqual(['a']);
  expect(gone).not.toHaveBeenCalled();
  expect(back).toHaveBeenCalledWith('blob:1');
});

it('frees the pictures shown longest ago, and all of them when the dialog closes', async () => {
  const previews = new CardPreviews(9, 2);
  ['a', 'b', 'c'].forEach((path) => previews.request(path, vi.fn()));
  previews.request('late', vi.fn());
  reads.slice(0, 3).forEach((read) => read.done(new ArrayBuffer(1)));
  await settle();
  expect(revoked).toEqual(['blob:1']);
  expect(previews.get('a')).toBeUndefined();

  previews.close();
  reads[3].done(new ArrayBuffer(1));
  await settle();
  expect(revoked).toEqual(['blob:1', 'blob:2', 'blob:3']);
});
