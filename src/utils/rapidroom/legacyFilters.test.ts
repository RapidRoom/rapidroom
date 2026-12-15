import { afterEach, describe, expect, it } from 'vitest';
import { EditedStatus, FlagStatus, RawStatus } from '../../types/library';
import { applySmartAlbumRules } from '../smartAlbums';
import { useLibraryStore } from '../../store/useLibraryStore';
import { migrateLegacyFilterSettings } from './legacyFilters';

const initialLibrary = useLibraryStore.getState();

afterEach(() => useLibraryStore.setState(initialLibrary, true));

describe('legacy filter migration', () => {
  it('moves persisted filters into visible pills and retains only RapidRoom criteria', () => {
    const original = {
      libraryFilter: ['iso>=1600'],
      filterCriteria: {
        rating: 4,
        ratingOperator: 'eq' as const,
        colors: ['red'],
        rawStatus: RawStatus.RawOnly,
        editedStatus: EditedStatus.EditedOnly,
        flagStatus: FlagStatus.Picked,
        noKeywords: true,
        denoiseStatus: 'marked' as const,
        sharpness: 'blurry' as const,
        sharpnessLevel: 'high' as const,
      },
    };

    const migrated = migrateLegacyFilterSettings(original);

    expect(migrated.libraryFilter).toEqual([
      'iso>=1600',
      'rating:4',
      'type:raw',
      'edited:yes',
      'flag:pick',
      'label:red',
      'kw:none',
    ]);
    expect(migrated.filterCriteria).toEqual({ denoiseStatus: 'marked', sharpnessLevel: 'high' });
    expect(original.filterCriteria.rating).toBe(4);
    expect(original.filterCriteria.sharpness).toBe('blurry');
  });

  it('does not change settings when only RapidRoom filters remain', () => {
    const settings = {
      libraryFilter: ['rating>=3'],
      filterCriteria: { denoiseStatus: 'marked' as const, sharpnessLevel: 'high' as const },
    };

    expect(migrateLegacyFilterSettings(settings)).toBe(settings);
  });

  it('translates v1 smart-album filters without hiding them in filterCriteria', () => {
    applySmartAlbumRules({
      version: 1,
      scope: { type: 'folder', path: '/photos' },
      filter: {
        rating: 3,
        colors: ['blue'],
        rawStatus: RawStatus.NonRawOnly,
        editedStatus: EditedStatus.UneditedOnly,
        flagStatus: FlagStatus.ExcludeRejected,
        denoiseStatus: 'done',
      },
      search: { tags: ['iso>=800'], text: '', mode: 'AND' },
      sort: { key: 'name', order: 'asc' },
      grouping: 'off',
    });

    expect(useLibraryStore.getState().searchCriteria.tags).toEqual([
      'iso>=800',
      'rating>=3',
      '-type:raw',
      'edited:no',
      '-flag:reject',
      'label:blue',
    ]);
    expect(useLibraryStore.getState().filterCriteria).toMatchObject({
      rating: 0,
      colors: [],
      rawStatus: RawStatus.All,
      denoiseStatus: 'done',
    });
  });
});
