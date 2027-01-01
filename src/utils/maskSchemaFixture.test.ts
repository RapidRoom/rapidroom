import * as prettier from 'prettier';
import { describe, expect, it } from 'vitest';
import { Mask, SubMaskMode, ToolType, type RangeSample, type SubMask } from '../types/masks';
import { INITIAL_MASK_CONTAINER, normalizeLoadedAdjustments, type Adjustments } from './adjustments';
import { createPanelSubMask } from './maskUtils';
import { featherChange } from './rapidroom/edgeFeather';
import { pickRange } from './rapidroom/rangeMask';

// Sub-masks exactly as the Masks panel adds them, and after a first stroke, drag or pen
// path. The MCP mask schema must accept every one of them: masks.rs reads this file in
// `gui_sub_masks_round_trip_through_the_mcp_validator`, and adds the AI result fields
// from the Rust result structs. Regenerate with:
//   npx vitest run src/utils/maskSchemaFixture.test.ts -u
const FIXTURE = 'src-tauri/src/integrations/mcp/gui_sub_masks.json';
// Mask containers as the panel adds them and as loading a sidecar normalizes them; masks.rs
// checks LOCAL_ADJUSTMENTS against their adjustment keys and validates them.
const CONTAINER_FIXTURE = 'src-tauri/src/integrations/mcp/gui_mask_containers.json';

const IMAGE = { width: 6000, height: 4000 };
const GEOMETRY = { rotation: 1.5, flipHorizontal: true, flipVertical: false, orientationSteps: 1 };
const STROKE_TYPES = [Mask.Brush, Mask.Flow, Mask.MatchBrush, Mask.Clone, Mask.Heal, Mask.Liquify, Mask.Retouch];

// The canvas stores image-space strokes; `flow` is set only on Flow masks.
const stroke = (type: Mask, tool: ToolType) => ({
  brushSize: 180,
  feather: 0.5,
  ...(type === Mask.Flow ? { flow: 10 } : {}),
  points: [
    { x: 1200.5, y: 900 },
    { x: 1260, y: 940.25 },
  ],
  tool,
});

// What the canvas leaves after the first interaction: `isInitialDraw` cleared and the
// other shape's handles kept, plus a typical second-turn rotation for shape handles.
const drawn = (subMask: SubMask): SubMask => {
  const parameters = { ...subMask.parameters };
  delete parameters.isInitialDraw;
  switch (subMask.type) {
    case Mask.Radial:
      Object.assign(parameters, { centerX: 3000, centerY: 2000, radiusX: 800, radiusY: 600, rotation: 412.5 });
      break;
    case Mask.Linear:
      Object.assign(parameters, { startX: 2000, startY: 1500, endX: 2000, endY: 2500, range: 320 });
      break;
    case Mask.Rectangle:
      Object.assign(parameters, { width: 1500, height: 900, rotation: -275, roundness: 0.4 });
      break;
    case Mask.Pen:
      Object.assign(parameters, {
        closed: true,
        points: [
          { id: 'p1', x: 1000, y: 1000, inX: -40, inY: 0, outX: 40, outY: 0 },
          { id: 'p2', x: 1800, y: 1100, inX: 0, inY: -40, outX: 0, outY: 40 },
          { id: 'p3', x: 1400, y: 1700, inX: 30, inY: 10, outX: -30, outY: -10 },
        ],
      });
      break;
    case Mask.Polygon:
      Object.assign(parameters, {
        points: [
          { x: 1000, y: 1000 },
          { x: 1800, y: 1100 },
          { x: 1400, y: 1700 },
        ],
      });
      break;
    case Mask.Color:
    case Mask.Luminance: {
      const sample: RangeSample = { x: 3100, y: 1900, reference: [96, 128, 200] };
      const picked = pickRange(subMask.type, { ...parameters, ...GEOMETRY }, sample, false);
      Object.assign(parameters, picked);
      break;
    }
    case Mask.AiSubject:
    case Mask.AiForeground:
    case Mask.AiSky:
    case Mask.AiText:
    case Mask.AiFace:
      Object.assign(parameters, featherChange(subMask, 40));
      break;
    default:
      if (STROKE_TYPES.includes(subMask.type)) {
        parameters.lines = [stroke(subMask.type, ToolType.Brush), stroke(subMask.type, ToolType.Eraser)];
      }
  }
  return { ...subMask, id: `${subMask.id}-drawn`, parameters };
};

describe('GUI sub-mask shapes for the MCP schema', () => {
  it('matches the committed fixture', async () => {
    const created = Object.values(Mask).map((type) => {
      const subMask = createPanelSubMask(type, IMAGE, GEOMETRY, SubMaskMode.Additive);
      // i18n is not loaded here, so translated default names can be empty.
      return { ...subMask, id: `gui-${type}`, name: type === Mask.AiText ? subMask.name : subMask.name || type };
    });
    const fixture = [...created, ...created.map(drawn)];
    const formatted = await prettier.format(JSON.stringify(fixture), { parser: 'json' });
    await expect(formatted).toMatchFileSnapshot(`../../${FIXTURE}`);
  });

  it('matches the committed mask container fixture', async () => {
    const subMask = { ...createPanelSubMask(Mask.Radial, IMAGE, GEOMETRY), id: 'gui-radial', name: 'Radial' };
    const added = { ...INITIAL_MASK_CONTAINER, id: 'gui-added', name: 'Mask 1', subMasks: [subMask] };
    // An older sidecar: only a few adjustments and the legacy sectionVisibility map.
    const legacy = {
      id: 'gui-loaded',
      name: 'Mask 2',
      visible: true,
      invert: false,
      opacity: 80,
      adjustments: { exposure: 0.5, sectionVisibility: { color: false } },
      subMasks: [subMask],
    };
    const { masks } = normalizeLoadedAdjustments({ masks: [legacy] } as unknown as Adjustments);
    const formatted = await prettier.format(JSON.stringify([added, ...masks]), { parser: 'json' });
    await expect(formatted).toMatchFileSnapshot(`../../${CONTAINER_FIXTURE}`);
  });
});
