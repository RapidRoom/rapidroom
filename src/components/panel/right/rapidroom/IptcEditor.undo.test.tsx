// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { toast } from 'react-toastify';
import { expect, it, vi } from 'vitest';
import IptcEditor from '../IptcEditor';
import { invoke, mockCommand } from '../../../../test/tauriMock';
import { getImmichAlbumImages } from '../../../../utils/immichApi';
import { noteNewNames } from '../../../../utils/rapidroom/pendingValues';
import { forgetLibraryChanges, nextLibraryUndo } from '../../../../utils/libraryUndo';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const type = async (input: HTMLInputElement, text: string) => {
  await act(async () => input.focus());
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
};

const enter = async (input: HTMLInputElement, text: string) => {
  await type(input, text);
  await act(async () => input.blur());
};

it('undoing an entry tells a field that was never filled from one that was cleared', async () => {
  const meta = { creator: '', cleared: ['creator'] };
  mockCommand('load_meta_for_paths', () => ({ metas: { '/a.jpg': meta }, unread: [] }));
  mockCommand('set_meta_for_paths', () => null);
  const node = document.body.appendChild(document.createElement('div'));
  const root = createRoot(node);
  await act(async () => root.render(<IptcEditor targetPaths={['/a.jpg']} />));
  const [title, creator] = node.querySelectorAll('input');

  for (const [input, field, untouched] of [
    [title, 'title', ['title']],
    [creator, 'creator', []],
  ] as const) {
    await enter(input, 'Typed');
    expect(invoke).toHaveBeenLastCalledWith('load_meta_for_paths', expect.anything());
    await act(async () => nextLibraryUndo()!.undo());
    expect(invoke.mock.calls.filter(([command]) => command === 'set_meta_for_paths').at(-1)![1]).toEqual({
      paths: ['/a.jpg'],
      patch: { [field]: '', untouched },
    });
  }
  await act(async () => root.unmount());
  node.remove();
  forgetLibraryChanges();
});

it('a text that loads after the field has focus, or an entry left with Escape, is not saved as cleared', async () => {
  invoke.mockClear();
  let load = (_metas: unknown) => {};
  mockCommand('load_meta_for_paths', () => new Promise((resolve) => (load = resolve)));
  const node = document.body.appendChild(document.createElement('div'));
  const root = createRoot(node);
  await act(async () => root.render(<IptcEditor targetPaths={['/a.jpg']} />));
  const title = node.querySelector('input')!;
  await act(async () => title.focus());
  await act(async () => load({ metas: { '/a.jpg': { title: 'Harbour' } }, unread: [] }));
  await act(async () => title.blur());
  expect(title.value).toBe('Harbour');

  await type(title, '');
  await act(async () => title.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  expect(title.value).toBe('Harbour');
  expect(invoke).toHaveBeenCalledTimes(1);
  await act(async () => root.unmount());
  node.remove();
});

it('a text that could not be saved stays in the field, marked, and leaving the field again saves it (#1221)', async () => {
  vi.spyOn(toast, 'error').mockImplementation(() => 'error');
  vi.spyOn(console, 'error').mockImplementation(() => {});
  const stored: Record<string, { title: string }> = { '/a.jpg': { title: 'Old' }, '/b.jpg': { title: 'Old' } };
  let unsaved = ['/a.jpg', '/b.jpg'];
  mockCommand('load_meta_for_paths', () => ({ metas: structuredClone(stored), unread: [] }));
  mockCommand('set_meta_for_paths', (args) => {
    const { paths, patch } = args as { paths: string[]; patch: { title: string } };
    for (const path of paths) if (!unsaved.includes(path)) stored[path] = { title: patch.title };
    return paths.filter((path) => unsaved.includes(path)).map((path) => ({ path, reason: 'Permission denied' }));
  });
  const writes = () => invoke.mock.calls.filter(([command]) => command === 'set_meta_for_paths').length;
  const node = document.body.appendChild(document.createElement('div'));
  const root = createRoot(node);
  await act(async () => root.render(<IptcEditor targetPaths={['/a.jpg', '/b.jpg']} />));
  const title = node.querySelector('input')!;
  const before = writes();

  await enter(title, 'Harbour');
  expect([title.value, title.getAttribute('aria-invalid'), writes() - before]).toEqual(['Harbour', 'true', 1]);
  // Nothing was typed since.
  await act(async () => title.focus());
  await act(async () => title.blur());
  expect([title.value, title.getAttribute('aria-invalid'), writes() - before]).toEqual(['Harbour', 'true', 2]);

  await act(async () => title.focus());
  await act(async () => title.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  expect([title.value, title.getAttribute('aria-invalid'), writes() - before]).toEqual(['Old', 'false', 2]);

  // One of the two gets it: the field shows that they differ.
  unsaved = ['/b.jpg'];
  await enter(title, 'Harbour');
  expect([title.value, title.placeholder, title.getAttribute('aria-invalid')]).toEqual([
    '',
    'metadata.iptc.mixed',
    'false',
  ]);
  unsaved = [];
  await enter(title, 'Harbour');
  expect([title.value, stored['/b.jpg'].title]).toEqual(['Harbour', 'Harbour']);
  await act(async () => root.unmount());
  node.remove();
  forgetLibraryChanges();
  vi.restoreAllMocks();
});

it('a text goes to the photo it was typed for when another photo opens meanwhile', async () => {
  const metas: Record<string, { title: string }> = { '/a.jpg': { title: 'Harbour' }, '/b.jpg': { title: 'Bridge' } };
  mockCommand('load_meta_for_paths', () => ({ metas, unread: [] }));
  mockCommand('set_meta_for_paths', () => null);
  const node = document.body.appendChild(document.createElement('div'));
  const root = createRoot(node);
  const open = (path: string) => act(async () => root.render(<IptcEditor targetPaths={[path]} />));
  const saved = () => invoke.mock.calls.filter(([command]) => command === 'set_meta_for_paths').map(([, args]) => args);

  await open('/a.jpg');
  const title = node.querySelector('input')!;
  invoke.mockClear();
  await type(title, 'Old harbour');
  await open('/b.jpg');
  expect(title.value).toBe('Old harbour');
  await act(async () => title.blur());
  expect(saved()).toEqual([{ paths: ['/a.jpg'], patch: { title: 'Old harbour' } }]);
  expect(title.value).toBe('Bridge');

  // Also under the name that the photo got while the text was typed.
  await open('/a.jpg');
  invoke.mockClear();
  await type(title, 'New harbour');
  const rename = (path: string) => (path === '/a.jpg' ? '/c.jpg' : path);
  metas['/c.jpg'] = metas['/a.jpg'];
  noteNewNames(rename, ['/c.jpg']);
  await open('/c.jpg');
  await act(async () => title.blur());
  expect(saved()).toEqual([{ paths: ['/c.jpg'], patch: { title: 'New harbour' } }]);
  await act(async () => root.unmount());
  node.remove();
  forgetLibraryChanges();
});

// #1348: undo of a caption on a photo that nobody had opened took away the one on the server.
it('a text on an Immich photo starts from the one that only the server had', async () => {
  const photo = '/cache/1/IMG.ARW';
  const stored: Record<string, { title: string }> = { [photo]: { title: '' } };
  mockCommand('immich_get_images', () => [{ path: photo }]);
  mockCommand('immich_read_values', () => {
    stored[photo] = { title: 'Harbour' };
    return [{ path: photo, rating: 0 }];
  });
  mockCommand('load_meta_for_paths', () => ({ metas: structuredClone(stored), unread: [] }));
  mockCommand('set_meta_for_paths', () => null);
  await getImmichAlbumImages('immich:1');
  const node = document.body.appendChild(document.createElement('div'));
  const root = createRoot(node);
  await act(async () => root.render(<IptcEditor targetPaths={[photo]} />));
  invoke.mockClear();
  await enter(node.querySelector('input')!, 'Bridge');
  await act(async () => nextLibraryUndo()!.undo());
  const saved = invoke.mock.calls.filter(([command]) => command === 'set_meta_for_paths').map(([, args]) => args);
  expect(saved).toMatchObject([{ patch: { title: 'Bridge' } }, { patch: { title: 'Harbour' } }]);
  await act(async () => root.unmount());
  node.remove();
  forgetLibraryChanges();
});
