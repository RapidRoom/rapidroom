// @vitest-environment jsdom
import { act, createElement, type ReactElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import Waveform from '../../panel/editor/Waveform';
import Filmstrip from '../../panel/Filmstrip';
import Button from '../../ui/Button';
import { Thumbnail } from '../../panel/library/LibraryItems';
import ClassicHistogram from './ClassicHistogram';
import ClassicModuleBar from './ClassicModuleBar';
import ClassicFilmstripFrame from './ClassicFilmstripFrame';
import { useApplyClassicLook } from '../../../hooks/rapidroom/useClassicLook';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useEditorStore } from '../../../store/useEditorStore';
import { classicFirstImageIndex } from '../../../utils/rapidroom/classicGrid';
import { ThumbnailAspectRatio, type AppSettings } from '../../../types/settings';
import type { ImageFile } from '../../../types/library';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, options?: Record<string, unknown>) =>
      options ? `${key} ${Object.values(options).join(' ')}` : key,
  }),
}));

beforeAll(() => {
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
});

const initialSettings = useSettingsStore.getState();
const initialEditor = useEditorStore.getState();
let root: Root;
let container: HTMLDivElement;

function Look({ children }: { children: ReactElement }) {
  useApplyClassicLook();
  return children;
}

function mount(preset: AppSettings['workspacePreset'], element: ReactElement) {
  useSettingsStore.setState({
    appSettings: { ...initialSettings.appSettings, workspacePreset: preset } as AppSettings,
  });
  act(() => root.render(createElement(Look, null, element)));
}

const waveform = (theme?: string) =>
  createElement(Waveform, {
    histogramOnly: true,
    hasWaveform: false,
    hasHistogram: false,
    displayMode: 'histogram',
    setDisplayMode: vi.fn(),
    theme,
  });

const image = (path: string) => ({ path, tags: [], is_edited: false }) as unknown as ImageFile;
const thumbnail = (props: Record<string, unknown> = {}) =>
  createElement(Thumbnail, {
    path: '/photos/IMG_0001.ARW',
    rating: 0,
    flag: null,
    tags: [],
    aspectRatio: ThumbnailAspectRatio.Cover,
    onContextMenu: vi.fn(),
    onImageClick: vi.fn(),
    onImageDoubleClick: vi.fn(),
    onLoad: vi.fn(),
    ...props,
  });
const filmstrip = (extra: Record<string, unknown> = {}) =>
  createElement(Filmstrip, {
    imageList: [image('/photos/a.ARW'), image('/photos/b.ARW'), image('/photos/c.ARW')],
    imageRatings: {},
    isLoading: false,
    multiSelectedPaths: ['/photos/b.ARW'],
    selectedImage: { path: '/photos/b.ARW' } as never,
    thumbnailAspectRatio: ThumbnailAspectRatio.Cover,
    ...extra,
  });

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  useSettingsStore.setState(initialSettings);
  useEditorStore.setState(initialEditor);
  document.documentElement.removeAttribute('data-classic');
  document.documentElement.removeAttribute('style');
  document.body.removeAttribute('style');
});

describe('default look', () => {
  it.each(['rapidroom' as const, undefined])(
    'adds no Classic class, attribute or style with the %s preset',
    (preset) => {
      mount(preset, createElement('div', null, waveform('light'), thumbnail(), filmstrip()));
      expect(container.innerHTML).not.toContain('classic');
      expect(container.innerHTML).not.toContain('data-classic');
      expect(document.body.getAttribute('style')).toBeNull();
    },
  );

  it('keeps the scope as it was, including the Light theme inversion', () => {
    mount('rapidroom', waveform('light'));
    const scope = container.firstElementChild as HTMLElement;
    expect(scope.className).toBe(
      'relative w-full h-full bg-surface rounded-lg overflow-hidden border-border-color shadow-inner',
    );
    expect((scope.firstElementChild as HTMLElement).style.filter).toBe('invert(1) hue-rotate(180deg)');
  });

  it('keeps the Library header icon button as it was', () => {
    mount('rapidroom', createElement(Button, { className: 'h-12 w-12 bg-surface p-0', children: 'x' }));
    expect((container.firstElementChild as HTMLElement).className).not.toContain('classic');
  });

  it('keeps the grid cell classes', () => {
    mount('rapidroom', thumbnail());
    expect((container.firstElementChild as HTMLElement).className).toBe(
      'w-full h-full bg-surface rounded-md overflow-hidden cursor-pointer group relative flex flex-col transition-all duration-150 transform-gpu [-webkit-mask-image:-webkit-radial-gradient(white,black)]',
    );
  });
});

describe.each(['classic', 'classic-dark'] as const)('%s', (preset) => {
  it('pins the Classic palette on <body> and removes it again', () => {
    mount(preset, createElement('div'));
    const variable = (name: string) => document.body.style.getPropertyValue(name);
    expect(variable('--color-bg-primary')).toBe(preset === 'classic' ? '#222222' : '#161616');
    expect(variable('--app-surface')).toBe(preset === 'classic' ? '#292929' : '#1c1c1c');
    mount('rapidroom', createElement('div'));
    expect(document.body.style.length).toBe(0);
  });

  it('draws the scope on its own grey and ignores the Light theme inversion', () => {
    mount(preset, waveform('light'));
    const scope = container.firstElementChild as HTMLElement;
    expect(scope.className).toContain('classic-scope');
    expect((scope.firstElementChild as HTMLElement).style.filter).toBe('none');
  });

  it('numbers grid cells and marks the selected one', () => {
    mount(preset, thumbnail({ classicIndex: 6, isSelected: true }));
    const cell = container.firstElementChild as HTMLElement;
    expect(cell.className).toContain('classic-cell');
    expect(cell.getAttribute('data-classic-state')).toBe('selected');
    expect(cell.querySelector('.classic-cell-index')!.textContent).toBe('7');
  });

  it('keeps the padding of a 48×48 icon button, while plain buttons take the Classic padding', () => {
    mount(
      preset,
      createElement(
        'div',
        null,
        createElement(Button, { className: 'h-12 w-12 bg-surface p-0', children: 'x' }),
        createElement(Button, { children: 'Reset' }),
      ),
    );
    const [icon, plain] = [...container.querySelectorAll('button')];
    expect(icon.className).toContain('classic-button-icon');
    expect(plain.className).toContain('classic-button');
    expect(plain.className).not.toContain('classic-button-icon');
  });

  it('shows the module bar with the active module marked', () => {
    const onDevelop = vi.fn();
    mount(
      preset,
      createElement(ClassicModuleBar, { activeView: 'library', developDisabled: false, onLibrary: vi.fn(), onDevelop }),
    );
    const [library, develop] = [...container.querySelectorAll('button')];
    expect(library.getAttribute('aria-current')).toBe('page');
    expect(develop.getAttribute('aria-current')).toBeNull();
    act(() => develop.click());
    expect(onDevelop).toHaveBeenCalled();
  });

  it('puts the filmstrip behind an info bar with the photo count, selection and name, and numbers its cells', () => {
    mount(preset, filmstrip());
    const bar = container.querySelector('[data-testid="classic-filmstrip-bar"]')!;
    expect(bar.textContent).toContain('lightroomWorkspace.filmstripPhotos 3');
    expect(bar.textContent).toContain('lightroomWorkspace.filmstripSelected 1');
    expect(bar.textContent).toContain('b.ARW');
  });

  it('shows the clipping triangles and the EXIF row, and the triangles switch the overlay', () => {
    useEditorStore.setState({
      selectedImage: { exif: { ExposureTime: 0.004, FNumber: 2.8, PhotographicSensitivity: 400, FocalLength: 35 } },
    } as never);
    const toggle = vi.fn();
    mount(preset, createElement(ClassicHistogram, { onToggleClipping: toggle, children: createElement('div') }));
    const triangles = container.querySelectorAll('.classic-clip-triangle');
    expect(triangles).toHaveLength(2);
    act(() => (triangles[1] as HTMLElement).click());
    expect(toggle).toHaveBeenCalledTimes(1);
    expect(container.querySelector('[data-testid="classic-exif-row"]')!.textContent).toContain('400');
  });

  it('shows no EXIF row for a photo without EXIF data', () => {
    useEditorStore.setState({ selectedImage: { exif: {} } } as never);
    mount(preset, createElement(ClassicHistogram, { onToggleClipping: vi.fn(), children: createElement('div') }));
    expect(container.querySelector('[data-testid="classic-exif-row"]')).toBeNull();
  });
});

describe('classicFirstImageIndex', () => {
  it('counts the photos in the rows above, skipping headers', () => {
    const rows = [
      { type: 'header' },
      { type: 'images', images: [1, 2, 3] },
      { type: 'header' },
      { type: 'images', images: [4, 5] },
      { type: 'images', images: [6] },
    ];
    expect([1, 3, 4].map((row) => classicFirstImageIndex(rows, row))).toEqual([0, 3, 5]);
  });
});

describe('ClassicFilmstripFrame', () => {
  it('shows no name when nothing is selected', () => {
    mount(
      'classic',
      createElement(ClassicFilmstripFrame, { imageList: [], multiSelectedPaths: [], children: createElement('i') }),
    );
    expect(container.querySelector('.classic-filmstrip-name')).toBeNull();
  });
});
