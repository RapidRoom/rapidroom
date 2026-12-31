// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { useMcpBridge } from '../../hooks/useMcpBridge';
import { useEditorStore } from '../../store/useEditorStore';
import { setCatalogPresets } from '../../store/usePresetCatalog';
import { emit, mockCommand } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { INITIAL_ADJUSTMENTS } from '../adjustments';
import { listMcpPresets } from '../mcpPresets';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const path = '/photos/a.raw';
const image = { path, width: 6000, height: 4000, isRaw: true, isReady: true, exif: {} } as SelectedImage;
const responses: Array<Record<string, unknown>> = [];

it('reads, changes and copies the Styles of photos that are open or not', async () => {
  const adjustments = { ...INITIAL_ADJUSTMENTS, exposure: 0.7 };
  const [b, c] = ['/photos/b.jpg', '/photos/c.jpg'];
  const disk = new Map<string, string>();
  useEditorStore.setState({ selectedImage: image, adjustments, history: [adjustments], historyIndex: 0 });
  mockCommand('read_batch_style_photo', (args) => {
    const saved = disk.get(String(args!.path)) ?? '{"adjustments":null,"appliedPreset":null}';
    const { adjustments, appliedPreset: record } = JSON.parse(saved);
    return { saved, adjustments, record, pasted: null, size: null, cameraModel: null };
  });
  mockCommand('write_batch_style_photos', (args) => {
    const edits = args!.edits as { path: string; next: string }[];
    edits.forEach(({ path, next }) => disk.set(path, next));
    return { succeeded: edits.map(({ path }) => path), failed: [] };
  });
  mockCommand('count_batch_edits', () => ({ count: 1 }));
  mockCommand('queue_ai_jobs', () => undefined);
  setCatalogPresets(
    [40, 20].map((contrast) => ({
      preset: { id: `c${contrast}`, name: `C${contrast}`, presetType: 'style', adjustments: { contrast } },
    })),
  );
  const [forty, twenty] = (await listMcpPresets({})).presets.map(({ id }) => id);
  for (const name of ['save_applied_preset', 'save_metadata_and_update_thumbnail', 'validate_mcp_adjustments'])
    mockCommand(name, () => undefined);
  mockCommand('load_applied_preset', () => null);
  mockCommand('mcp_control_status', () => ({ available: true, enabled: true, port: 7790, generation: 2 }));
  mockCommand('sync_editor_state', () => ({ imagePath: path, editRevision: 'revision', validationError: null }));
  mockCommand('ui_response', (args) => responses.push(args!));
  useEditorStore.subscribe((state, previous) => {
    if (state.adjustments !== previous.adjustments)
      useEditorStore.setState({
        lastRenderedAdjustments: state.adjustments,
        previewRenderVersion: state.previewRenderVersion + 1,
      });
  });
  const root = createRoot(document.createElement('div'));
  const Harness = () => (useMcpBridge(async () => {}), null);
  await act(async () => root.render(createElement(Harness)));
  const run = async (kind: string, payload: Record<string, unknown>, target = path) => {
    const count = responses.length;
    await act(async () => {
      const baseAdjustments = useEditorStore.getState().adjustments;
      await emit('mcp-command', { requestId: 'styles', kind, path: target, baseAdjustments, ...payload });
      await vi.waitFor(() => expect(responses).toHaveLength(count + 1), { timeout: 5000 });
    });
    return responses.at(-1)! as unknown as { error: string | null; response: Record<string, unknown> };
  };
  const list = async (target: string) => (await run('list-applied-styles', {}, target)).response.styles;

  const applied = await run('apply-style-to-images', { imagePaths: [b], options: { presetId: forty, amount: 50 } }, '');
  expect(applied).toMatchObject({ error: null, response: { count: 1, failed: [], skipped: 0 } });
  expect(await list(b)).toMatchObject([{ presetId: forty, amount: 50, position: 1 }]);

  await run('apply-preset', { options: { presetId: twenty } });
  setCatalogPresets([]);
  const changed = await run('set-style-amount', { options: { presetId: twenty, amount: 150 } });
  expect(changed).toMatchObject({ error: null, response: { styleCount: 1 } });
  expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 0.7, contrast: 30 });

  const copied = await run('copy-styles', { imagePaths: [b, c], options: { sourceImagePath: path } }, '');
  expect(copied).toMatchObject({ error: null, response: { count: 2, styleCount: 1 } });
  for (const target of [b, c]) {
    expect(await list(target)).toMatchObject([{ presetId: twenty, amount: 150 }]);
    expect(JSON.parse(disk.get(target)!).adjustments).toMatchObject({ exposure: 0, contrast: 30 });
  }
  expect(
    (await run('copy-styles', { imagePaths: [b], options: { sourceImagePath: '/none.jpg' } }, '')).error,
  ).toContain('no Styles');
  expect((await run('copy-styles', { imagePaths: [path], options: { sourceImagePath: b } }, '')).error).toContain(
    'became active',
  );
  await act(async () => root.unmount());
});
