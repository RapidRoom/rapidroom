import { describe, expect, it } from 'vitest';
import { markExtrasRejected } from './duplicateMarking';
import { ImageFlag, type ImageFile } from '../types/library';

const image = (path: string, flag: ImageFlag | null = null) => ({ path, flag }) as ImageFile;

describe('markExtrasRejected', () => {
  it('flags exactly the extras, and the undo puts back each earlier flag', () => {
    const calls: Array<[ImageFlag | null, string[], { exact: true }]> = [];
    const undo = markExtrasRejected(
      [image('/a'), image('/b', ImageFlag.Pick), image('/c'), image('/keeper', ImageFlag.Pick)],
      ['/a', '/b', '/c'],
      (flag, paths, options) => calls.push([flag, paths, options]),
    );
    expect(calls).toEqual([[ImageFlag.Reject, ['/a', '/b', '/c'], { exact: true }]]);
    undo();
    expect(calls.slice(1)).toEqual([
      [null, ['/a', '/c'], { exact: true }],
      [ImageFlag.Pick, ['/b'], { exact: true }],
    ]);
  });
});
