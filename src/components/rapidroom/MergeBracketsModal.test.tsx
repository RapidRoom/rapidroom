// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import '../../i18n';
import { useHdrQueue } from '../../store/rapidroomHdrQueue';
import { useLibraryStore } from '../../store/useLibraryStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import type { ImageFile } from '../../types/library';
import { openHdrBrackets, useHdrBracketRequest } from '../../utils/rapidroom/hdrBracketRequest';
import { JobsMenu } from '../panel/library/JobsMenu';
import MergeBracketsModal from './MergeBracketsModal';

vi.mock('../../utils/thumbnails', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../utils/thumbnails')>()),
  requestThumbnails: (paths: string[]) => {
    asked.push(...paths);
    return () => {};
  },
}));
const asked: string[] = vi.hoisted(() => []);
/** Shows the element in the window, or not. */
const show = new Map<Element, (isIntersecting: boolean) => void>();
globalThis.IntersectionObserver = class {
  constructor(private readonly call: (entries: { isIntersecting: boolean }[]) => void) {}
  observe(element: Element) {
    show.set(element, (isIntersecting) => this.call([{ isIntersecting }]));
  }
  disconnect() {}
} as unknown as typeof IntersectionObserver;

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
} as unknown as typeof ResizeObserver;

const image = (name: string, extra: Partial<ImageFile> = {}): ImageFile => ({
  path: `/day/${name}`,
  modified: 0,
  rating: 0,
  flag: null,
  is_edited: false,
  is_virtual_copy: false,
  is_raw: true,
  group_id: null,
  ...extra,
});
const names = (letter: string, count = 3) => Array.from({ length: count }, (_, index) => `${letter}${index + 1}.ARW`);
const exifOf = (path: string) => {
  const [, letter, number] = /(\w)(\d+)\.ARW$/.exec(path)!;
  const minute = String(letter.charCodeAt(0) - 97).padStart(2, '0');
  return {
    DateTimeOriginal: `2026-10-10 12:${minute}:0${number}`,
    ExposureTime: `1/${2 ** Number(number) * 10}`,
    PhotographicSensitivity: '100',
    ExposureMode: '2',
  };
};

let root: Root;
let container: HTMLDivElement;
const merges: string[][] = [];
const boxes = () => [...container.querySelectorAll<HTMLInputElement>('[role="dialog"] label input')].slice(1);
const button = (text: string) =>
  [...document.querySelectorAll('button')].find((candidate) => candidate.textContent?.startsWith(text))!;
const click = (element: Element) =>
  act(async () => void element.dispatchEvent(new MouseEvent('click', { bubbles: true })));

beforeEach(async () => {
  resetTauriMock();
  localStorage.clear();
  merges.length = 0;
  useHdrQueue.setState({ merges: [] });
  mockCommand(Invokes.ReadExifForPaths, (args) =>
    Object.fromEntries((args as { paths: string[] }).paths.map((path) => [path, exifOf(path)])),
  );
  mockCommand(Invokes.ReadBracketFacts, (args) =>
    (args as { brackets: string[][] }).brackets.map(([first]) => ({
      merged: first.includes('b1') ? 'b1_Hdr.dng' : null,
      isWritable: true,
    })),
  );
  mockCommand(Invokes.MergeHdrInBackground, (args) => {
    merges.push((args as { paths: string[] }).paths);
    return new Promise(() => {});
  });
  mockCommand(Invokes.StopBackgroundMerge, () => {});
  container = document.body.appendChild(document.createElement('div'));
  root = createRoot(container);
  await act(async () =>
    root.render(
      <>
        <MergeBracketsModal />
        <JobsMenu />
      </>,
    ),
  );
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
});

const open = async (images: ImageFile[], selection: string[] = []) => {
  useLibraryStore.setState({ imageList: images, offlineFolder: null, expandedStacks: new Set() });
  await act(async () => openHdrBrackets(selection));
  await act(async () => {});
};

it('ticks the good brackets, says what is wrong with the others and merges the ticked ones', async () => {
  const photos = ['a', 'b', 'c'].flatMap((letter) => names(letter)).concat(names('d', 2), names('e', 9), names('f'));
  await open(photos.map((name) => image(name)));
  const dialog = container.querySelector('[role="dialog"]')!;
  expect(dialog.textContent).toContain('23 images · Brackets found: 6');
  expect(dialog.textContent).toContain('Already merged: b1_Hdr.dng');
  expect(dialog.textContent).toContain('Only two photos');
  expect(dialog.textContent).toContain('3 images · +1 / 0 / -1 EV');
  expect(
    boxes()
      .slice(0, 6)
      .map(({ checked }) => checked),
  ).toEqual([true, false, true, false, true, true]);
  await click(boxes()[0]);
  await click(boxes()[1]);
  await click(button('Merge (4)'));
  expect(useHdrBracketRequest.getState().photos).toBeNull();
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  expect(useHdrQueue.getState().merges.map(({ count }) => count)).toEqual([3, 3, 9, 3]);
  expect(merges).toEqual([names('b').map((name) => `/day/${name}`)]);

  // The waiting ones are in the jobs list, each with a button to skip it.
  await click(container.querySelector('button[aria-haspopup]')!);
  const skips = [...document.querySelectorAll('[data-tooltip="Skip"]')];
  expect(skips).toHaveLength(4);
  await click(skips[2]);
  expect(useHdrQueue.getState().merges).toHaveLength(3);
});

it('looks at the selection only, with the hidden photos of a collapsed stack', async () => {
  const stacked = names('a').map((name, position) => image(name, { stack: { id: 's', position } }));
  const images = [...stacked, ...names('b').map((name) => image(name)), ...names('c').map((name) => image(name))];
  await open(images, ['/day/a1.ARW', '/day/c1.ARW', '/day/c2.ARW', '/day/c3.ARW']);
  expect(useHdrBracketRequest.getState().photos?.map(({ path }) => path)).toEqual(
    [...names('a'), ...names('c')].map((name) => `/day/${name}`),
  );
});

it('explains what it looked for when there is none', async () => {
  await open([image('a1.ARW'), image('b1.ARW'), image('c1.ARW', { is_virtual_copy: true })]);
  const dialog = container.querySelector('[role="dialog"]')!;
  expect(dialog.textContent).toContain('2 images · Brackets found: 0');
  expect(dialog.textContent).toContain('A bracket is a series of photos');
  await click(button('Close'));
  expect(container.querySelector('[role="dialog"]')).toBeNull();
});

it('turns a calm spinner, without a live blur behind it, while it looks for brackets (#1401)', async () => {
  mockCommand(Invokes.ReadBracketFacts, () => new Promise(() => {}));
  await open(names('a').map((name) => image(name)));
  const spinner = container.querySelector('[role="dialog"] [data-calm-spinner]');
  expect(spinner).not.toBeNull();
  expect(container.querySelector('.animate-spin')).toBeNull();
  expect(container.querySelector('.backdrop-blur-xs')!.className).toContain(
    'has-[[data-calm-spinner]]:backdrop-blur-none',
  );
});

it('asks for the thumbnails of the rows in view only', async () => {
  asked.length = 0;
  await open([...names('a'), ...names('c')].map((name) => image(name)));
  expect(asked).toEqual([]);
  const row = boxes()[1].closest('label')!;
  await act(async () => show.get(row)!(true));
  expect(asked).toEqual(names('c').map((name) => `/day/${name}`));
});
