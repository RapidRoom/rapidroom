import { describe, expect, it } from 'vitest';
import { computeSortedLibrary } from './useSortedLibrary';
import { RawStatus, SortDirection, type FilterCriteria, type ImageFile } from '../types/library';
import { type FocusScores, sharpnessFilterActive, withoutSharpnessFilter } from '../utils/focusScores';

const makeImage = (path: string): ImageFile => ({
  exif: null,
  flag: null,
  group_id: null,
  is_cloud_placeholder: false,
  is_edited: false,
  is_raw: true,
  is_virtual_copy: false,
  is_video: false,
  modified: 0,
  path,
  rating: 0,
  tags: [],
});

// A burst: b is the sharpest, d missed focus, e has no usable preview, f is not measured yet.
const imageList = ['/a.arw', '/b.arw', '/c.arw', '/d.arw', '/e.arw', '/f.arw'].map(makeImage);
const focusScores: FocusScores = {
  '/a.arw': { sharpness: 72, blurLevel: 0 },
  '/b.arw': { sharpness: 81.5, blurLevel: 0 },
  '/c.arw': { sharpness: 63, blurLevel: 1 },
  '/d.arw': { sharpness: 17, blurLevel: 3 },
  '/e.arw': null,
};

const run = (order: string, filter: Partial<FilterCriteria> = {}, key = 'sharpness') =>
  computeSortedLibrary(
    {
      imageList,
      imageRatings: {},
      filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All, ...filter },
      searchCriteria: { tags: [], text: '', mode: 'AND' },
      sortCriteria: { key, order },
      focusScores,
    },
    { appSettings: {} },
  ).map((image) => image.path);

describe('sharpness sort', () => {
  it('puts the sharpest first when descending and unscored photos last', () => {
    expect(run(SortDirection.Descending)).toEqual(['/b.arw', '/a.arw', '/c.arw', '/d.arw', '/e.arw', '/f.arw']);
  });

  it('puts the blurriest first when ascending, unscored photos still last', () => {
    expect(run(SortDirection.Ascending)).toEqual(['/d.arw', '/c.arw', '/a.arw', '/b.arw', '/e.arw', '/f.arw']);
  });
});

describe('sharpness filter', () => {
  it('shows every photo when off', () => {
    expect(run(SortDirection.Ascending, { sharpness: 'all' }, 'name')).toHaveLength(6);
  });

  it('uses the culling Low/Medium/High blur thresholds', () => {
    const blurry = (sharpnessLevel: FilterCriteria['sharpnessLevel']) =>
      run(SortDirection.Ascending, { sharpness: 'blurry', sharpnessLevel }, 'name');
    expect(blurry('low')).toEqual(['/d.arw']);
    expect(blurry('medium')).toEqual(['/d.arw']);
    expect(blurry('high')).toEqual(['/c.arw', '/d.arw']);
    expect(blurry(undefined)).toEqual(['/d.arw']);
  });

  it('shows only sharp photos, never unscored ones', () => {
    expect(run(SortDirection.Ascending, { sharpness: 'sharp', sharpnessLevel: 'high' }, 'name')).toEqual([
      '/a.arw',
      '/b.arw',
    ]);
    expect(run(SortDirection.Ascending, { sharpness: 'sharp', sharpnessLevel: 'medium' }, 'name')).toEqual([
      '/a.arw',
      '/b.arw',
      '/c.arw',
    ]);
  });
});

describe('saved filter', () => {
  it('leaves the Blurry / Sharp choice out of settings but keeps the level', () => {
    const criteria: FilterCriteria = {
      colors: ['red'],
      rating: 3,
      rawStatus: RawStatus.All,
      sharpness: 'sharp',
      sharpnessLevel: 'high',
    };
    const saved = withoutSharpnessFilter(criteria);
    expect(saved).toEqual({ colors: ['red'], rating: 3, rawStatus: RawStatus.All, sharpnessLevel: 'high' });
    expect(sharpnessFilterActive(saved)).toBe(false);
    expect(criteria.sharpness).toBe('sharp');
  });
});
