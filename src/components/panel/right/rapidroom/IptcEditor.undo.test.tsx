// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import IptcEditor from '../IptcEditor';
import { invoke, mockCommand } from '../../../../test/tauriMock';
import { forgetLibraryChanges, nextLibraryUndo } from '../../../../utils/libraryUndo';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const enter = async (input: HTMLInputElement, text: string) => {
  await act(async () => input.focus());
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => input.blur());
};

it('undoing an entry tells a field that was never filled from one that was cleared', async () => {
  const meta = { creator: '', cleared: ['creator'] };
  mockCommand('load_meta_for_paths', () => ({ '/a.jpg': meta }));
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
