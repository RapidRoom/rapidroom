import { afterEach, expect, it } from 'vitest';
import type { ImageFile } from '../types/library';
import { followReviewPaths, pendingRejects, useReviewStore } from './useReviewStore';

const initial = useReviewStore.getState();
afterEach(() => useReviewStore.setState(initial, true));

const follow = (moves: Record<string, string>) => followReviewPaths((path) => moves[path] ?? path);
const twins = { reason: 'similar' as const, paths: ['/a/x', '/b/x'], best: '/b/x', scores: { '/a/x': 5, '/b/x': 5 } };

it('a photo moved onto its identical twin is listed once, and undo lists both again', () => {
  useReviewStore.setState({ groups: { duplicates: [{ ...twins }], culling: [{ ...twins }] } });
  follow({ '/a/x': '/b/x' });
  const { groups } = useReviewStore.getState();
  expect(groups.duplicates![0]!.paths).toEqual(['/b/x']);
  expect(groups.culling![0]!.paths).toEqual(['/b/x']);

  follow({ '/b/x': '/a/x' });
  expect([...useReviewStore.getState().groups.duplicates![0]!.paths].sort()).toEqual(['/a/x', '/b/x']);
  expect(useReviewStore.getState().groups.culling![0]!.scores).toEqual(twins.scores);

  // Both are ordinary photos again.
  follow({ '/b/x': '/b/y' });
  expect([...useReviewStore.getState().groups.duplicates![0]!.paths].sort()).toEqual(['/a/x', '/b/y']);
});

it('twins that undo takes apart are two photos again, also when the files of a shot are known', () => {
  const shots = { '/a/x.raw': '/a/x', '/a/x.jpg': '/a/x', '/b/x.raw': '/b/x' };
  const paths = Object.keys(shots);
  useReviewStore.setState({ groups: { duplicates: null, culling: [{ reason: 'similar', paths, shots }] } });
  follow({ '/a/x.raw': '/b/x.raw' });
  follow({ '/b/x.raw': '/a/x.raw' });
  expect(useReviewStore.getState().groups.culling![0]!.shots).toEqual(shots);
});

it('the photo to keep is not suggested as a reject because its twin was', () => {
  useReviewStore.setState({ groups: { duplicates: null, culling: [{ ...twins }] }, suggestedRejects: ['/a/x'] });
  follow({ '/a/x': '/b/x' });
  expect(useReviewStore.getState().suggestedRejects).toEqual([]);
});

it('after a rename of the joined photo, the photo that gets its old name is not in the results', () => {
  useReviewStore.setState({ groups: { duplicates: [{ ...twins, paths: ['/a/x', '/b/x', '/c/x'] }], culling: null } });
  const paths = () => [...useReviewStore.getState().groups.duplicates![0]!.paths].sort();
  follow({ '/a/x': '/b/x' });
  const swap = { '/b/x': '/b/w', '/b/w': '/b/x' };
  follow(swap);
  expect(paths()).toEqual(['/b/w', '/c/x']);
  follow(swap);
  follow({ '/b/x': '/a/x' });
  expect(paths()).toEqual(['/a/x', '/b/x', '/c/x']);
});

it('a suggested photo that got two stars or more in the results is not rejected with the others', () => {
  const images = ['/a', '/b', '/c'].map((path) => ({ path, flag: null }) as unknown as ImageFile);
  expect(pendingRejects(['/a', '/b', '/c'], images, { '/a': 2, '/b': 1 })).toEqual(['/b', '/c']);
});
