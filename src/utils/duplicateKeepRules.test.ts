import { describe, expect, it } from 'vitest';
import {
  chooseKeeper,
  DEFAULT_KEEP_RULES,
  extrasToReject,
  isInFolder,
  isWorked,
  KeepCandidate,
  KeepRuleSettings,
  normalizeKeepRules,
  reclaimableBytes,
} from './duplicateKeepRules';

const copy = (path: string, extra: Partial<KeepCandidate> = {}): KeepCandidate => ({
  path,
  modified: 1000,
  isRaw: false,
  worked: false,
  ...extra,
});

const only = (rules: KeepRuleSettings['rules'], preferredFolders: string[] = []): KeepRuleSettings => ({
  rules,
  preferredFolders,
});

describe('chooseKeeper', () => {
  it('keeps a copy the user worked on over an untouched one, whatever the rules say', () => {
    const candidates = [copy('/a/IMG.jpg'), copy('/z/backup/deep/IMG.jpg', { worked: true, modified: 9999 })];
    const settings = only([{ id: 'preferredFolder' }, { id: 'modified', prefer: 'older' }], ['/a']);
    expect(chooseKeeper(candidates, settings)).toBe('/z/backup/deep/IMG.jpg');
  });

  it('lets the rules choose among several worked copies', () => {
    const candidates = [copy('/b/IMG.jpg', { worked: true }), copy('/a/IMG.jpg', { worked: true }), copy('/c/IMG.jpg')];
    expect(chooseKeeper(candidates, only([{ id: 'preferredFolder' }], ['/b']))).toBe('/b/IMG.jpg');
  });

  it('prefers the earliest listed folder, matching on folder boundaries', () => {
    const candidates = [copy('/photos2/IMG.jpg'), copy('/photos/IMG.jpg'), copy('/archive/IMG.jpg')];
    const settings = only([{ id: 'preferredFolder' }], ['/archive', '/photos']);
    expect(chooseKeeper(candidates, settings)).toBe('/archive/IMG.jpg');
    expect(chooseKeeper(candidates.slice(0, 2), settings)).toBe('/photos/IMG.jpg');
    expect(isInFolder('/photos2/IMG.jpg', '/photos')).toBe(false);
    expect(isInFolder('/photos/sub/IMG.jpg', '/photos/')).toBe(true);
    expect(isInFolder('C:\\Pics\\IMG.jpg', 'C:/Pics')).toBe(true);
  });

  it('prefers a format', () => {
    const candidates = [copy('/a/IMG.jpeg'), copy('/b/IMG.ARW', { isRaw: true }), copy('/c/IMG.png')];
    expect(chooseKeeper(candidates, only([{ id: 'format', prefer: 'raw' }]))).toBe('/b/IMG.ARW');
    expect(chooseKeeper(candidates, only([{ id: 'format', prefer: 'jpeg' }]))).toBe('/a/IMG.jpeg');
  });

  it('prefers older or newer modification times, unknown times last', () => {
    const candidates = [copy('/a/x.jpg', { modified: 0 }), copy('/b/x.jpg', { modified: 50 }), copy('/c/x.jpg')];
    expect(chooseKeeper(candidates, only([{ id: 'modified', prefer: 'older' }]))).toBe('/b/x.jpg');
    expect(chooseKeeper(candidates, only([{ id: 'modified', prefer: 'newer' }]))).toBe('/c/x.jpg');
    const unknown = [copy('/b/x.jpg', { modified: 0 }), copy('/a/x.jpg', { modified: -1 })];
    expect(chooseKeeper(unknown, only([{ id: 'modified', prefer: 'older' }]))).toBe('/a/x.jpg');
  });

  it('prefers the shortest path', () => {
    const candidates = [copy('/photos/2024/trip/IMG.jpg'), copy('/photos/IMG.jpg')];
    expect(chooseKeeper(candidates, only([{ id: 'shortestPath' }]))).toBe('/photos/IMG.jpg');
  });

  it('applies rules in order until one copy is left', () => {
    const candidates = [
      copy('/keep/a/IMG.jpg', { modified: 300 }),
      copy('/keep/IMG.jpg', { modified: 200 }),
      copy('/other/IMG.jpg', { modified: 100 }),
    ];
    const folderFirst = only([{ id: 'preferredFolder' }, { id: 'modified', prefer: 'older' }], ['/keep']);
    expect(chooseKeeper(candidates, folderFirst)).toBe('/keep/IMG.jpg');
    const dateFirst = only([{ id: 'modified', prefer: 'older' }, { id: 'preferredFolder' }], ['/keep']);
    expect(chooseKeeper(candidates, dateFirst)).toBe('/other/IMG.jpg');
  });

  it('breaks a full tie by path so the answer never depends on input order', () => {
    const a = [copy('/b/IMG.jpg'), copy('/a/IMG.jpg'), copy('/c/IMG.jpg')];
    expect(chooseKeeper(a, only([]))).toBe('/a/IMG.jpg');
    expect(chooseKeeper([...a].reverse(), only([]))).toBe('/a/IMG.jpg');
  });

  it('uses the default rules', () => {
    const candidates = [copy('/a/deep/IMG.jpg', { modified: 10 }), copy('/b/IMG.jpg', { modified: 20 })];
    expect(chooseKeeper(candidates, DEFAULT_KEEP_RULES)).toBe('/a/deep/IMG.jpg');
  });
});

describe('isWorked', () => {
  it('counts edits, ratings, picks, labels and tags', () => {
    expect(isWorked({ is_edited: false, rating: 0, flag: null, tags: [] })).toBe(false);
    expect(isWorked({ is_edited: true })).toBe(true);
    expect(isWorked({ rating: 2 })).toBe(true);
    expect(isWorked({ rating: 0 }, 3)).toBe(true);
    expect(isWorked({ flag: 'pick' })).toBe(true);
    expect(isWorked({ flag: 'reject' })).toBe(false);
    expect(isWorked({ tags: ['color:red'] })).toBe(true);
    expect(isWorked(undefined)).toBe(false);
  });
});

describe('normalizeKeepRules', () => {
  it('drops unknown and repeated rules and keeps valid choices', () => {
    expect(
      normalizeKeepRules({
        rules: [
          { id: 'format', prefer: 'jpeg' },
          { id: 'delete' },
          { id: 'format', prefer: 'raw' },
          { id: 'modified', prefer: 'sideways' },
        ],
        preferredFolders: ['/a', 3, ''],
      }),
    ).toEqual({
      rules: [
        { id: 'format', prefer: 'jpeg' },
        { id: 'modified', prefer: 'older' },
      ],
      preferredFolders: ['/a'],
    });
    expect(normalizeKeepRules(undefined)).toBe(DEFAULT_KEEP_RULES);
  });
});

describe('marking', () => {
  const groups = [
    {
      files: [
        { path: '/a/1.jpg', size: 100, sidecarBytes: 0 },
        { path: '/b/1.jpg', size: 100, sidecarBytes: 20 },
        { path: '/c/1.jpg', size: 100, sidecarBytes: 0 },
      ],
    },
    {
      files: [
        { path: '/a/2.jpg', size: 50, sidecarBytes: 0 },
        { path: '/b/2.jpg', size: 50, sidecarBytes: 0 },
      ],
    },
  ];

  it('counts reclaimable space from the extras and their sidecars', () => {
    expect(reclaimableBytes(groups[0].files, '/a/1.jpg')).toBe(220);
    expect(reclaimableBytes(groups[0].files, '/b/1.jpg')).toBe(200);
  });

  it('rejects only the extras of selected groups, never a keeper', () => {
    expect(extrasToReject(groups, ['/b/1.jpg', '/a/2.jpg'], [true, true])).toEqual([
      '/a/1.jpg',
      '/c/1.jpg',
      '/b/2.jpg',
    ]);
    expect(extrasToReject(groups, ['/b/1.jpg', '/a/2.jpg'], [false, true])).toEqual(['/b/2.jpg']);
  });
});
