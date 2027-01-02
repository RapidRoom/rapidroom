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
const PAIR = '/cache/3/IMG.ARW';
const DENOISED = '/cache/1/IMG_Denoised.tiff';
const COPY = `${PHOTO}?vc=a1b2c3`;

beforeEach(async () => {
  resetTauriMock();
  const images = [PHOTO, OTHER, PAIR, DENOISED, COPY, '/photos/a.jpg'].map((path) => ({ path }) as ImageFile);
  mockCommand('immich_get_images', () => images.slice(0, 5));
  mockCommand('immich_media_refs', (args) =>
    (args as { paths: string[] }).paths.map((path) =>
      [PHOTO, OTHER, PAIR].includes(path.split('?vc=')[0]) ? { server: 's', asset: path } : null,
    ),
  );
  // The JPEG of PHOTO goes only with a whole stack, and no question leads to that.
  mockCommand('immich_stands_for_two', (args) => {
    const { paths, wholeStack } = args as { paths: string[]; wholeStack?: boolean };
    return paths.includes(PAIR) || (wholeStack && paths.includes(PHOTO));
  });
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

// #1423
it('says that a RAW and its JPEG shown as one both go', async () => {
  expect(await words([PAIR])).toEqual(['onePhoto', 'toImmichTrash', 'immichPairs', 'moreOptions']);
  expect(await words([OTHER, PAIR])).toEqual(['several', 'toImmichTrash', 'immichPairs', 'moreOptions']);
  expect(await words([`${PAIR}?vc=a1b2c3`])).toEqual(['oneCopy', 'toTrash', 'moreOptions']);
});

it('asks no server for photos on this computer', async () => {
  vi.mocked(invoke).mockClear();
  expect(await words(['/photos/a.jpg'])).toEqual(['onePhoto', 'toTrash', 'moreOptions']);
  expect(invoke).not.toHaveBeenCalled();
});
