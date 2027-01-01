// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import { useCameraProfiles } from '../../store/useCameraProfiles';
import CameraProfileRow from './CameraProfileRow';

const mocks = vi.hoisted(() => ({
  t: (key: string, values?: Record<string, string>) => [key, ...Object.values(values ?? {})].join(' '),
  invoke: vi.fn(),
  open: vi.fn(),
  toast: { success: vi.fn(), info: vi.fn(), warning: vi.fn(), error: vi.fn() },
  hover: { show: vi.fn(), leave: vi.fn() },
  refreshThumbnails: vi.fn(),
}));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: mocks.t }) }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: mocks.open }));
vi.mock('react-toastify', () => ({ toast: mocks.toast }));
vi.mock('../../utils/thumbnails', () => ({ refreshThumbnailsInView: mocks.refreshThumbnails }));
vi.mock('../../hooks/useEditorActions', () => ({ useHoverPreview: () => mocks.hover }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const standard = { name: 'Camera ST', digest: 'st', camera: 'a7c2' };
const portrait = { name: 'Camera PT', digest: 'pt', camera: 'a7c2' };
const other = { name: 'Camera ST', digest: 'other', camera: 'a7r5' };

let node: HTMLDivElement;
let root: Root;
let adjustments: Adjustments;

const render = async (props: { hasCameraMatch?: boolean; cameraId?: string | null } = {}) => {
  const setAdjustments = (update: (prev: Adjustments) => Adjustments) => {
    adjustments = update(adjustments);
  };
  await act(async () =>
    root.render(
      <CameraProfileRow
        adjustments={adjustments}
        setAdjustments={setAdjustments}
        hasCameraMatch
        cameraId="a7c2"
        {...props}
      />,
    ),
  );
};
const trigger = () => node.querySelector<HTMLButtonElement>('button[aria-haspopup]')!;
const options = () => [...document.querySelectorAll<HTMLButtonElement>('[role=option]')];
const option = (text: string) => options().find((item) => item.textContent!.includes(text))!;
const openMenu = () => act(async () => trigger().click());
const pick = async (text: string) => {
  await openMenu();
  await act(async () => option(text).click());
};

beforeEach(() => {
  vi.clearAllMocks();
  adjustments = { ...INITIAL_ADJUSTMENTS, cameraMatch: true };
  useCameraProfiles.setState({ entries: [portrait, standard, other] });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
});

it("offers Match Camera, Neutral and this camera's profiles only", async () => {
  await render();
  expect(trigger().textContent).toBe('adjustments.basic.cameraMatch');
  await openMenu();
  expect(options().map((item) => item.textContent)).toEqual([
    'adjustments.basic.cameraMatch',
    'adjustments.basic.profile.neutral',
    'Camera PT',
    'Camera ST',
    'adjustments.basic.profile.import',
  ]);
});

it('keeps Match Camera as the fallback of a profile, and Neutral clears both', async () => {
  await render();
  await pick('Camera ST');
  expect(adjustments).toMatchObject({ cameraMatch: true, cameraProfile: { name: 'Camera ST', digest: 'st' } });
  await render();
  expect(node.textContent).toContain('adjustments.basic.cameraProfileAmount');
  expect(node.textContent).not.toContain('adjustments.basic.cameraMatchAmount');
  await pick('neutral');
  expect(adjustments).toMatchObject({ cameraMatch: false, cameraProfile: null });
  await render();
  expect(node.querySelector('input[type=range]')).toBeNull();
});

it('starts another profile at 100, and keeps the Amount of the same one', async () => {
  adjustments = { ...adjustments, cameraProfile: { name: 'Camera ST', digest: 'st' }, cameraProfileAmount: 1 };
  await render();
  await pick('Camera ST');
  expect(adjustments.cameraProfileAmount).toBe(1);
  await openMenu();
  const over = new MouseEvent('mouseover', { bubbles: true });
  await act(async () => option('Camera PT').dispatchEvent(over));
  expect(mocks.hover.show.mock.lastCall![0](adjustments).cameraProfileAmount).toBe(100);
  await act(async () => option('Camera PT').click());
  expect(adjustments).toMatchObject({ cameraProfile: { name: 'Camera PT' }, cameraProfileAmount: 100 });
});

it('previews the entry under the pointer without changing the edit', async () => {
  await render();
  await openMenu();
  const enter = (element: Element) =>
    act(async () => element.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  await enter(option('Camera PT'));
  const build = mocks.hover.show.mock.lastCall![0];
  expect(build(adjustments).cameraProfile).toEqual({ name: 'Camera PT', digest: 'pt' });
  expect(adjustments.cameraProfile).toBeNull();
  await enter(option('profile.import'));
  expect(mocks.hover.show).toHaveBeenLastCalledWith(null);
});

it('uses the profile of the same name on another camera', async () => {
  adjustments = { ...adjustments, cameraProfile: { name: 'Camera ST', digest: 'st' } };
  await render({ cameraId: 'a7r5' });
  expect(trigger().textContent).toBe('Camera ST');
  expect(node.querySelector('[role=status]')).toBeNull();
});

it('says so when the profile is missing', async () => {
  adjustments = { ...adjustments, cameraProfile: { name: 'Camera VV', digest: 'vv' } };
  await render();
  expect(trigger().textContent).toBe('adjustments.basic.profile.missing Camera VV');
  expect(node.querySelector('[role=status]')!.textContent).toBe('adjustments.basic.profile.missingDesc Camera VV');
  expect(adjustments.cameraProfile).toEqual({ name: 'Camera VV', digest: 'vv' });
});

it('says so for a raw that cannot use profiles, such as a merged photo', async () => {
  await render({ cameraId: null });
  await openMenu();
  expect(options().map((item) => item.textContent)).toEqual([
    'adjustments.basic.cameraMatch',
    'adjustments.basic.profile.neutral',
    'adjustments.basic.profile.unusable',
  ]);
  expect(option('profile.unusable').disabled).toBe(true);
  expect(node.querySelector('[role=status]')).toBeNull();
});

it('does not ask for a file when a raw that cannot use profiles names one', async () => {
  adjustments = { ...adjustments, cameraProfile: { name: 'Camera ST', digest: 'st' } };
  await render({ cameraId: null });
  expect(trigger().textContent).toBe('Camera ST');
  expect(node.querySelector('[role=status]')!.textContent).toBe('adjustments.basic.profile.unusableDesc Camera ST');
  expect(node.querySelector('input[type=range]')).toBeNull();
  await pick('profile.neutral');
  expect(adjustments.cameraProfile).toBeNull();
});

it('imports files and names those that are not for this photo', async () => {
  mocks.open.mockResolvedValue(['/a/ST.dcp', '/a/BW.dcp', '/a/x.dcp']);
  mocks.invoke.mockImplementation(async (command: string) =>
    command === 'import_camera_profiles'
      ? { imported: ['st', 'other'], blackAndWhite: ['Camera BW'], failed: ['x.dcp'] }
      : [standard, other],
  );
  await render();
  await pick('profile.import');
  expect(mocks.invoke).toHaveBeenCalledWith('import_camera_profiles', {
    sourcePaths: ['/a/ST.dcp', '/a/BW.dcp', '/a/x.dcp'],
  });
  expect(mocks.toast.success).toHaveBeenCalledOnce();
  expect(mocks.refreshThumbnails).toHaveBeenCalledOnce();
  expect(mocks.toast.info.mock.lastCall![0]).toContain('otherCamera Camera ST');
  expect(mocks.toast.warning.mock.lastCall![0]).toContain('blackAndWhite Camera BW');
  expect(mocks.toast.error.mock.lastCall![0]).toContain('failed x.dcp');
  expect(adjustments.cameraProfile).toBeNull();
});

it('removes the chosen profile and keeps the choice', async () => {
  adjustments = { ...adjustments, cameraProfile: { name: 'Camera ST', digest: 'st' } };
  mocks.invoke.mockImplementation(async (command: string) => (command === 'list_camera_profiles' ? [portrait] : null));
  await render();
  await pick('profile.remove');
  expect(mocks.invoke).toHaveBeenCalledWith('remove_camera_profile', { digest: 'st' });
  expect(mocks.refreshThumbnails).toHaveBeenCalledOnce();
  await render();
  expect(node.querySelector('[role=status]')).not.toBeNull();
});

it('starts no preview from a menu that is fading out', async () => {
  await render();
  await openMenu();
  const behind = option('Camera PT');
  await act(async () => option('Camera ST').click());
  expect(behind.isConnected).toBe(true);
  mocks.hover.show.mockClear();
  await act(async () => behind.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  expect(mocks.hover.show).not.toHaveBeenCalled();
});

it('does not call two copies of a file for another camera imported for this photo', async () => {
  mocks.open.mockResolvedValue(['/a/ST.dcp', '/a/ST copy.dcp']);
  mocks.invoke.mockImplementation(async (command: string) =>
    command === 'import_camera_profiles'
      ? { imported: ['other', 'other'], blackAndWhite: [], failed: [] }
      : [standard, other],
  );
  await render();
  await pick('profile.import');
  expect(mocks.toast.success).not.toHaveBeenCalled();
  expect(mocks.toast.info).toHaveBeenCalledOnce();
});

it('lists what an import brought before it broke off', async () => {
  useCameraProfiles.setState({ entries: [] });
  mocks.open.mockResolvedValue(['/a/ST.dcp', '/a/PT.dcp']);
  mocks.invoke.mockImplementation(async (command: string) => {
    if (command === 'import_camera_profiles') throw 'No space left on device';
    return [standard];
  });
  vi.spyOn(console, 'error').mockImplementationOnce(() => {});
  await render();
  await pick('profile.import');
  expect(mocks.toast.error).toHaveBeenCalledWith('No space left on device');
  expect(useCameraProfiles.getState().entries).toEqual([standard]);
  expect(mocks.refreshThumbnails).toHaveBeenCalledOnce();
});

it('points to the whole name of a chosen profile, which the row can be too narrow for', async () => {
  const pointed = () => trigger().closest('[data-tooltip]')?.getAttribute('data-tooltip');
  adjustments = { ...adjustments, cameraProfile: { name: 'Camera ST', digest: 'st' } };
  await render();
  expect(pointed()).toBe('Camera ST');
  adjustments = { ...adjustments, cameraProfile: { name: 'Camera VV', digest: 'vv' } };
  await render();
  expect(pointed()).toBe('adjustments.basic.profile.missing Camera VV');
  adjustments = { ...adjustments, cameraProfile: null };
  await render();
  expect(pointed()).toBe('adjustments.basic.cameraMatchDesc');
});

it('opens a list that is not held to the width of the button', async () => {
  await render();
  await openMenu();
  const menu = document.querySelector<HTMLElement>('[data-dropdown-menu]')!;
  expect(menu.style.width).toBe('');
  expect(menu.style.right).not.toBe('');
});
