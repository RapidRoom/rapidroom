import { expect, it } from 'vitest';
import { createRelightLight, insertRelightLight, MAX_RELIGHT_LIGHTS } from './adjustments';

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
