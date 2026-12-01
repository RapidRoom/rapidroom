// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import ExportPresetsList from './ExportPresetsList';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('../../ui/Dropdown', () => ({
  default: ({ value, onChange }: { value: string; onChange: (id: string) => void }) => (
    <button data-testid="dd" data-value={value} onClick={() => onChange('custom')} />
  ),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
let host: HTMLDivElement | undefined;

afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  host?.remove();
  host = undefined;
});

it('keeps external recipe selection away from saved-preset mutation actions', async () => {
  const overwriteTooltip = 'ui.exportPresets.overwriteTooltip';
  const deleteTooltip = 'ui.exportPresets.deleteTooltip';
  function Harness({ selected }: { selected: string }) {
    return (
      <ExportPresetsList
        presets={[{ id: 'custom', name: 'Custom preset' }]}
        currentSettings={{}}
        onApplyPreset={vi.fn()}
        onPresetsChange={vi.fn()}
        builtIns={[{ label: 'Instagram', value: 'recipe-instagram' }]}
        builtIn={selected}
        syncSelection
        onApplyBuiltIn={vi.fn()}
      />
    );
  }
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root!.render(<Harness selected="custom" />));
  expect(host!.querySelector(`[data-tooltip="${overwriteTooltip}"]`)).not.toBeNull();
  expect(host!.querySelector(`[data-tooltip="${deleteTooltip}"]`)).not.toBeNull();

  await act(async () => root!.render(<Harness selected="recipe-instagram" />));
  expect(host!.querySelector(`[data-tooltip="${overwriteTooltip}"]`)).toBeNull();
  expect(host!.querySelector(`[data-tooltip="${deleteTooltip}"]`)).toBeNull();

  await act(async () => root!.render(<Harness selected="custom" />));
  expect(host!.querySelector(`[data-tooltip="${overwriteTooltip}"]`)).not.toBeNull();
  expect(host!.querySelector(`[data-tooltip="${deleteTooltip}"]`)).not.toBeNull();
});

it('keeps a selected saved preset when builtIn changes without syncSelection (video export)', async () => {
  const overwriteTooltip = 'ui.exportPresets.overwriteTooltip';
  function Harness({ selected }: { selected: string }) {
    return (
      <ExportPresetsList
        presets={[{ id: 'custom', name: 'Custom preset' }]}
        currentSettings={{}}
        onApplyPreset={vi.fn()}
        onPresetsChange={vi.fn()}
        builtIns={[{ label: 'Web', value: 'web' }]}
        builtIn={selected}
        onApplyBuiltIn={vi.fn()}
      />
    );
  }
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root!.render(<Harness selected="web" />));
  await act(async () => host!.querySelector<HTMLButtonElement>('[data-testid="dd"]')!.click());
  expect(host!.querySelector(`[data-tooltip="${overwriteTooltip}"]`)).not.toBeNull();
  await act(async () => root!.render(<Harness selected="custom" />));
  expect(host!.querySelector(`[data-tooltip="${overwriteTooltip}"]`)).not.toBeNull();
});
