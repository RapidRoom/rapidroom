import { beforeEach, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useLibraryStore } from '../../store/useLibraryStore';
import type { ImageFile } from '../../types/library';
import { getImmichAlbumImages } from '../immichApi';
import { deleteQuestion } from './deleteQuestion';

const t = ((key: string) => key.split('.').at(-1)) as never;
const words = async (paths: string[], withCopies = false) => (await deleteQuestion(paths, withCopies, t)).split(/\s+/);

const PHOTO = '/cache/1/IMG.ARW';
const OTHER = '/cache/2/IMG.ARW';
const DENOISED = '/cache/1/IMG_Denoised.tiff';
const COPY = `${PHOTO}?vc=a1b2c3`;

beforeEach(async () => {
  resetTauriMock();
  const images = [PHOTO, OTHER, DENOISED, COPY, '/photos/a.jpg'].map((path) => ({ path }) as ImageFile);
  mockCommand('immich_get_images', () => images.slice(0, 4));
  mockCommand('immich_media_refs', (args) =>
    (args as { paths: string[] }).paths.map((path) =>
      [PHOTO, OTHER].includes(path.split('?vc=')[0]) ? { server: 's', asset: path } : null,
    ),
  );
  await getImmichAlbumImages('immich:1');
  useLibraryStore.setState({ imageList: images });
});

// #1349: the question said of every photo that it is deleted for good.
it('says where the photos go', async () => {
  expect(await words([OTHER])).toEqual(['onePhoto', 'toImmichTrash', 'moreOptions']);
  expect(await words([PHOTO], true)).toEqual(['withCopies', 'toImmichTrash', 'immichCopies']);
  expect(await words([PHOTO, OTHER])).toEqual(['several', 'toImmichTrash', 'immichCopies', 'moreOptions']);
  expect(await words([OTHER, '/photos/a.jpg'])).toEqual(['several', 'toTrash', 'toImmichTrash', 'moreOptions']);
  // A copy made here and a virtual copy are files on this computer.
  expect(await words([DENOISED])).toEqual(['onePhoto', 'toTrash', 'moreOptions']);
  expect(await words([COPY])).toEqual(['oneCopy', 'toTrash', 'moreOptions']);
});

// #1431: it said that these copies are deleted for good.
const files = import.meta.glob<{ library: { delete: Record<string, string> } }>('../../i18n/locales/rapidroom/*.json', {
  eager: true,
});
it.each(Object.entries(files))('says in %s that virtual copies go to the trash of this computer', (_, { library }) => {
  const { immichCopies, toImmichTrash } = library.delete;
  // Both end with the same words: "this computer's trash".
  expect(toImmichTrash.slice(-9)).toBe(immichCopies.slice(-9));
});

it('asks no server for photos on this computer', async () => {
  vi.mocked(invoke).mockClear();
  expect(await words(['/photos/a.jpg'])).toEqual(['onePhoto', 'toTrash', 'moreOptions']);
  expect(invoke).not.toHaveBeenCalled();
});
