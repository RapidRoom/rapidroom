import { expect, it } from 'vitest';
import { createRelightLight, getRenderedRelightLightIds, insertRelightLight, MAX_RELIGHT_LIGHTS } from './adjustments';

it('limits further additions and duplicate insertions without deleting imported lights', () => {
  const lights = Array.from({ length: MAX_RELIGHT_LIGHTS - 1 }, () => createRelightLight(0.5, 0.5));
  const duplicate = createRelightLight(0.5, 0.5);
  const atLimit = insertRelightLight({ relightLights: lights }, duplicate, lights[0].id);

  expect(atLimit.relightLights).toEqual([lights[0], duplicate, ...lights.slice(1)]);
  expect(insertRelightLight(atLimit, duplicate)).toBe(atLimit);
  expect(insertRelightLight(atLimit, duplicate, lights[0].id)).toBe(atLimit);
  const imported = { relightLights: [...atLimit.relightLights, duplicate] };
  expect(insertRelightLight(imported, duplicate)).toBe(imported);
  expect(imported.relightLights).toHaveLength(MAX_RELIGHT_LIGHTS + 1);
});

it('marks only the first MAX_RELIGHT_LIGHTS visible lights as rendered', () => {
  const lights = Array.from({ length: MAX_RELIGHT_LIGHTS + 2 }, () => createRelightLight(0.5, 0.5));
  const rendered = getRenderedRelightLightIds(lights);
  expect(rendered.size).toBe(MAX_RELIGHT_LIGHTS);
  expect(lights.slice(0, MAX_RELIGHT_LIGHTS).every((light) => rendered.has(light.id))).toBe(true);
  expect(rendered.has(lights[MAX_RELIGHT_LIGHTS].id)).toBe(false);

  const hidden = { ...lights[0], visible: false } as (typeof lights)[number];
  const withHidden = [hidden, ...lights.slice(1)];
  const renderedHidden = getRenderedRelightLightIds(withHidden);
  expect(renderedHidden.has(hidden.id)).toBe(false);
  expect(renderedHidden.has(lights[MAX_RELIGHT_LIGHTS].id)).toBe(true);
  expect(renderedHidden.has(lights[MAX_RELIGHT_LIGHTS + 1].id)).toBe(false);
});
