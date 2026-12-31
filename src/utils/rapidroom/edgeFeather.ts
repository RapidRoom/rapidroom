import { Mask, type SubMask } from '../../types/masks';

const EDGE_FEATHER_TYPES = [Mask.AiSubject, Mask.AiForeground, Mask.AiSky, Mask.AiText, Mask.AiFace];

/**
 * What the Feather slider changes. A mask that leaves 0 gets the Feather that keeps the outline;
 * one that was feathered before 2.11 keeps the old one, so saved edits look the same.
 */
export const featherChange = (subMask: SubMask, feather: number): Record<string, number | boolean> =>
  EDGE_FEATHER_TYPES.includes(subMask.type) && !(subMask.parameters?.feather > 0)
    ? { feather, edgeFeather: true }
    : { feather };
