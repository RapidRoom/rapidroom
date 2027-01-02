// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import ImportSettingsModal from './ImportSettingsModal';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
let container: HTMLDivElement;

afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  container?.remove();
});

async function mount() {
  const onSave = vi.fn();
  const onClose = vi.fn();
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => {
    root?.render(
      <ImportSettingsModal fileCount={2} sourcePaths={[]} isOpen={true} onClose={onClose} onSave={onSave} />,
    );
  });
  return { onSave, onClose };
}

function setTemplate(value: string) {
  const input = container.querySelector<HTMLInputElement>('input[type="text"]');
  if (!input) throw new Error('Filename template input not found');
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  setter.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

function startImportButton(): HTMLButtonElement {
  const button = Array.from(container.querySelectorAll('button')).find(
    (b) => b.textContent === 'modals.importSettings.startImport',
  );
  if (!button) throw new Error('Start import button not found');
  return button;
}

describe('ImportSettingsModal', () => {
  it('disables import and ignores Enter when the filename template is empty or whitespace', async () => {
    const { onSave, onClose } = await mount();
    expect(startImportButton().disabled).toBe(false);

    await act(async () => {
      setTemplate('');
    });
    expect(startImportButton().disabled).toBe(true);

    await act(async () => {
      const dialogContent = container.querySelector('input[type="text"]')?.closest('div');
      dialogContent?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    expect(onSave).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();

    await act(async () => {
      setTemplate('   ');
    });
    expect(startImportButton().disabled).toBe(true);

    await act(async () => {
      setTemplate('{original_filename}');
    });
    expect(startImportButton().disabled).toBe(false);
    await act(async () => {
      startImportButton().click();
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('leaves Enter on a button to that button', async () => {
    const { onSave } = await mount();
    const enterOn = (element: Element) =>
      act(async () => void element.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    for (const button of container.querySelectorAll('button')) await enterOn(button);
    expect(onSave).not.toHaveBeenCalled();
    await enterOn(container.querySelector('input[type="text"]')!);
    expect(onSave).toHaveBeenCalledTimes(1);
  });
});
