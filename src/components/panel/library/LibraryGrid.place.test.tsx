// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import LibraryGrid from './LibraryGrid';
import { useLibraryStore } from '../../../store/useLibraryStore';
import {
  LibraryDisplayMode,
  LibraryViewMode,
  THUMBNAIL_SIZE_STEPS,
  ThumbnailAspectRatio,
  ThumbnailSize,
} from '../../../types/settings';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('./LibraryItems', () => ({
  Row: ({ index, style, rows }: { index: number; style: object; rows: { images?: { path: string }[] }[] }) => (
    <div style={style}>
      {rows[index].images?.map(({ path }) => (
        <i key={path} data-image-path={path} />
      ))}
    </div>
  ),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const HEIGHT = 700;
let width = 1280;
let root: Root;
let host: HTMLElement;
let props: Record<string, unknown>;
let observers: { callback: ResizeObserverCallback; target: Element }[] = [];

const measure = () =>
  observers.forEach(({ callback, target }) =>
    callback([{ target, contentRect: { width, height: HEIGHT } } as unknown as ResizeObserverEntry], {} as never),
  );
const photos = (count: number, folders = 1) =>
  Array.from({ length: count }, (_, i) => ({ path: `/p/d${Math.floor((i * folders) / count)}/${i}.jpg` }));
const render = (next: Record<string, unknown> = {}) => {
  props = { ...props, ...next };
  act(() => root.render(<LibraryGrid {...props} />));
};
const resize = (next: number) => {
  width = next;
  act(measure);
};
const list = () => host.querySelector<HTMLElement>('[role=list]')!;
const scrollTo = (top: number) =>
  act(() => {
    list().scrollTop = top;
    list().dispatchEvent(new Event('scroll'));
  });
const listHeight = () =>
  Math.max(...[...list().children].map((child) => parseFloat((child as HTMLElement).style.height)));

/** The photos in view with the middle of their row, measured from the top of the visible area. */
const inView = () => {
  const { scrollTop } = list();
  const photosInView: Record<string, number> = {};
  host.querySelectorAll<HTMLElement>('[data-image-path]').forEach((cell) => {
    const row = cell.parentElement!;
    const top = parseFloat(/translateY\((.+)px\)/.exec(row.style.transform)![1]) - scrollTop;
    const height = parseFloat(row.style.height);
    if (top + height > 0 && top < HEIGHT) photosInView[cell.dataset.imagePath!] = top + height / 2;
  });
  return photosInView;
};
const middlePhoto = () =>
  Object.entries(inView()).reduce((best, item) =>
    Math.abs(item[1] - HEIGHT / 2) < Math.abs(best[1] - HEIGHT / 2) ? item : best,
  )[0];

beforeEach(() => {
  observers = [];
  width = 1280;
  vi.stubGlobal(
    'ResizeObserver',
    class {
      constructor(private callback: ResizeObserverCallback) {}
      observe(target: Element) {
        observers.push({ callback: this.callback, target });
      }
      unobserve() {}
      disconnect() {
        observers = observers.filter(({ callback }) => callback !== this.callback);
      }
    },
  );
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(HEIGHT);
  useLibraryStore.setState({ libraryScrollTop: 0 });
  props = {
    imageList: photos(1500),
    libraryViewMode: LibraryViewMode.Flat,
    libraryDisplayMode: LibraryDisplayMode.Grid,
    thumbnailAspectRatio: ThumbnailAspectRatio.Cover,
    thumbnailSize: ThumbnailSize.Medium,
    thumbnailSizeOptions: THUMBNAIL_SIZE_STEPS,
    multiSelectedPaths: [],
    activePath: null,
    currentFolderPath: '/p',
  };
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  render();
  act(measure);
  // The list appears with the first measurement and needs its own height to draw every row in view.
  act(measure);
  // jsdom has no scrollTo. The grid calls it to show a selected photo that is cut off at the edge.
  list().scrollTo = () => {};
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

// jsdom leaves the scroll position where it is when the list gets shorter. So does WebKitGTK during a wheel gesture.
it.each([
  ['smaller thumbnails', () => render({ thumbnailSize: ThumbnailSize.ExtraSmall })],
  ['a wider window', () => resize(2500)],
  ['a filter', () => render({ imageList: photos(1500).slice(0, 40) })],
])('is never empty at the end of the list after %s', (_, change) => {
  scrollTo(listHeight() - HEIGHT);
  expect(Object.keys(inView())).toContain('/p/d0/1499.jpg');
  change();
  expect(list().scrollTop).toBeLessThanOrEqual(Math.max(0, listHeight() - HEIGHT));
  expect(Object.keys(inView()).length).toBeGreaterThan(0);
});

it.each([
  ['flat', { libraryViewMode: LibraryViewMode.Flat }],
  ['folders', { libraryViewMode: LibraryViewMode.Recursive, imageList: photos(1500, 12) }],
  ['justified', { thumbnailAspectRatio: ThumbnailAspectRatio.Justified }],
])('keeps the photo in the middle through every size and back (%s)', (_, view) => {
  render(view);
  scrollTo(40000);
  const start = list().scrollTop;
  const photo = middlePhoto();
  const steps = [2, 1, 0, 1, 2, 3, 4, 5, 4, 3];
  steps.forEach((step) => {
    render({ thumbnailSize: THUMBNAIL_SIZE_STEPS[step].id });
    expect(Object.keys(inView())).toContain(photo);
  });
  expect(list().scrollTop).toBe(start);
  resize(900);
  expect(Object.keys(inView())).toContain(photo);
  resize(1280);
  expect(list().scrollTop).toBe(start);
});

it('keeps the selected photo if it is in view, and the middle one if it is not', () => {
  scrollTo(40000);
  const shown = Object.entries(inView());
  const selected = shown.reduce((best, item) => (item[1] > best[1] && item[1] < HEIGHT ? item : best))[0];
  render({ activePath: selected, multiSelectedPaths: [selected] });
  scrollTo(40000);
  for (const step of [4, 5, 4, 3, 2, 1, 0]) {
    render({ thumbnailSize: THUMBNAIL_SIZE_STEPS[step].id });
    expect(inView()[selected]).toBeGreaterThan(0);
    expect(inView()[selected]).toBeLessThan(HEIGHT);
  }

  scrollTo(5000);
  const middle = middlePhoto();
  expect(Object.keys(inView())).not.toContain(selected);
  render({ thumbnailSize: ThumbnailSize.Large });
  expect(Object.keys(inView())).toContain(middle);
});

it('leaves the scroll position alone when photos are added, removed or sorted above the end', () => {
  scrollTo(20000);
  render({ imageList: photos(1500).reverse() });
  expect(list().scrollTop).toBe(20000);
  render({ imageList: photos(1400) });
  expect(list().scrollTop).toBe(20000);
});
