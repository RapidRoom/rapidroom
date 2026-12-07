// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { ImageFile } from '../types/library';
import { useFocusScoreStore } from '../store/useFocusScoreStore';
import { useLibraryStore } from '../store/useLibraryStore';
import type { FocusScore, FocusScores } from '../utils/focusScores';
import { useFocusScore, useFocusScoreEvents, useLibraryFocusScores } from './useFocusScores';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const photo = (path: string, modified: number): ImageFile =>
  ({
    exif: null,
    flag: null,
    is_cloud_placeholder: false,
    is_edited: false,
    is_raw: true,
    is_video: false,
    is_virtual_copy: false,
    modified,
    path,
    rating: 0,
    tags: [],
  }) as unknown as ImageFile;

const sharp: FocusScore = { sharpness: 90, blurLevel: 0 };
const blurry: FocusScore = { sharpness: 10, blurLevel: 3 };

let root: Root | undefined;
let container: HTMLDivElement | undefined;
let shown: FocusScore | null | undefined;

function Probe({ path }: { path: string }) {
  useFocusScoreEvents();
  useLibraryFocusScores();
  shown = useFocusScore(path);
  return null;
}

const mount = async (path: string) => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root!.render(<Probe path={path} />));
};

const setList = (images: ImageFile[]) => act(async () => useLibraryStore.setState({ imageList: images }));

const requestedPaths = () =>
  invoke.mock.calls
    .filter(([cmd]) => cmd === Invokes.RequestFocusScores)
    .map(([, args]) => (args as { paths: string[] }).paths);

describe('focus scores follow the file, not the path', () => {
  let answer: FocusScores;

  beforeEach(() => {
    answer = { '/lib/IMG_0005.ARW': sharp };
    mockCommand(Invokes.RequestFocusScores, () => answer);
    useFocusScoreStore.setState({ scores: {}, modified: {} });
    useLibraryStore.setState({ imageList: [photo('/lib/IMG_0005.ARW', 100)] });
  });

  afterEach(async () => {
    await act(async () => root?.unmount());
    container?.remove();
    root = undefined;
    container = undefined;
    shown = undefined;
    resetTauriMock();
  });

  it('asks again for the score of a photo whose file changed under the same name', async () => {
    await mount('/lib/IMG_0005.ARW');
    expect(shown).toEqual(sharp);
    expect(requestedPaths()).toHaveLength(1);

    answer = { '/lib/IMG_0005.ARW': blurry };
    await setList([photo('/lib/IMG_0005.ARW', 200)]);

    expect(requestedPaths()).toHaveLength(2);
    expect(shown).toEqual(blurry);
  });

  it('does not ask again while the file is unchanged', async () => {
    await mount('/lib/IMG_0005.ARW');
    await setList([photo('/lib/IMG_0005.ARW', 100)]);
    expect(requestedPaths()).toHaveLength(1);
    expect(shown).toEqual(sharp);
  });

  it('shows no score for the old file while the new one is measured', async () => {
    await mount('/lib/IMG_0005.ARW');
    mockCommand(Invokes.RequestFocusScores, () => new Promise(() => {}));
    await setList([photo('/lib/IMG_0005.ARW', 200)]);
    expect(shown).toBeUndefined();
  });

  it('re-scores the whole folder for sharpness sort when names stay but files change', async () => {
    useLibraryStore.setState({ sortCriteria: { key: 'sharpness', order: 'desc' } as never });
    await mount('/lib/other.ARW');
    expect(requestedPaths().filter((paths) => paths.includes('/lib/IMG_0005.ARW'))).toHaveLength(1);

    await setList([photo('/lib/IMG_0005.ARW', 200)]);
    expect(requestedPaths().filter((paths) => paths.includes('/lib/IMG_0005.ARW')).length).toBeGreaterThanOrEqual(2);
  });
});
