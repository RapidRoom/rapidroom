import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Adjustments } from '../utils/adjustments';
import { SelectedImage } from '../types/editor';

interface GuidedPerspectiveResult {
  valid?: boolean;
  forwardH?: number[];
  forward_h?: number[];
}

const IDENTITY_3X3 = [1, 0, 0, 0, 1, 0, 0, 0, 1];

export function multiply3x3(a: number[], b: number[]): number[] {
  if (!a || !b) return IDENTITY_3X3;
  const out = [0, 0, 0, 0, 0, 0, 0, 0, 0];
  for (let i = 0; i < 3; i++) {
    for (let j = 0; j < 3; j++) {
      out[i * 3 + j] = a[i * 3 + 0] * b[0 * 3 + j] + a[i * 3 + 1] * b[1 * 3 + j] + a[i * 3 + 2] * b[2 * 3 + j];
    }
  }
  return out;
}

export function invert3x3(h: number[]): number[] {
  if (!h) return IDENTITY_3X3;
  const a = h[0],
    b = h[1],
    c = h[2],
    d = h[3],
    e = h[4],
    f = h[5],
    g = h[6],
    hh = h[7],
    i = h[8];
  const A = e * i - f * hh,
    B = f * g - d * i,
    C = d * hh - e * g;
  const D = c * hh - b * i,
    E = a * i - c * g,
    F = b * g - a * hh;
  const G = b * f - c * e,
    H = c * d - a * f,
    I = a * e - b * d;
  const det = a * A + b * B + c * C;
  if (Math.abs(det) < 1e-15) return IDENTITY_3X3;
  const inv = 1.0 / det;
  return [A * inv, D * inv, G * inv, B * inv, E * inv, H * inv, C * inv, F * inv, I * inv];
}

export function useWarpMatrices(selectedImage: SelectedImage, adjustments: Adjustments) {
  const [forwardH, setForwardH] = useState<number[]>(IDENTITY_3X3);
  const [invH, setInvH] = useState<number[]>(IDENTITY_3X3);

  useEffect(() => {
    let cancelled = false;
    const calcMatrix = async () => {
      if (!selectedImage?.width || !selectedImage?.height) return;
      const Ow = selectedImage.width;
      const Oh = selectedImage.height;
      let guidedH = IDENTITY_3X3;
      const lines = adjustments.guidedPerspective?.lines || [];
      if (lines.length >= 2) {
        try {
          const res: GuidedPerspectiveResult = await invoke('calculate_guided_perspective', {
            lines,
            width: Ow,
            height: Oh,
          });
          const calculatedH = res.forwardH ?? res.forward_h;
          if (res.valid && calculatedH) {
            guidedH = calculatedH;
          }
        } catch (e) {
          console.error('Matrix calculation failed', e);
        }
        if (cancelled) return;
      }
      const ref_dim = 2000.0;
      const p_vert = ((adjustments.transformVertical ?? 0) / 100000.0) * (ref_dim / Oh);
      const p_horiz = (-(adjustments.transformHorizontal ?? 0) / 100000.0) * (ref_dim / Ow);
      const theta = ((adjustments.transformRotate ?? 0) * Math.PI) / 180.0;
      const aspect = adjustments.transformAspect ?? 0;
      const aspect_factor = aspect >= 0.0 ? 1.0 + aspect / 100.0 : 1.0 / (1.0 + Math.abs(aspect) / 100.0);
      const scale_factor = (adjustments.transformScale ?? 100) / 100.0;
      const off_x = ((adjustments.transformXOffset ?? 0) / 100.0) * Ow;
      const off_y = ((adjustments.transformYOffset ?? 0) / 100.0) * Oh;

      const cx = Ow / 2.0;
      const cy = Oh / 2.0;
      const t_center = [1, 0, cx, 0, 1, cy, 0, 0, 1];
      const t_uncenter = [1, 0, -cx, 0, 1, -cy, 0, 0, 1];
      const m_perspective = [1, 0, 0, 0, 1, 0, p_horiz, p_vert, 1];
      const m_rotate = [Math.cos(theta), -Math.sin(theta), 0, Math.sin(theta), Math.cos(theta), 0, 0, 0, 1];
      const m_scale = [scale_factor * aspect_factor, 0, 0, 0, scale_factor, 0, 0, 0, 1];
      const m_offset = [1, 0, off_x, 0, 1, off_y, 0, 0, 1];

      let f = multiply3x3(t_center, m_offset);
      f = multiply3x3(f, m_perspective);
      f = multiply3x3(f, m_rotate);
      f = multiply3x3(f, m_scale);
      f = multiply3x3(f, guidedH);
      f = multiply3x3(f, t_uncenter);

      setForwardH(f);
      setInvH(invert3x3(f));
    };
    calcMatrix();
    return () => {
      cancelled = true;
    };
  }, [
    selectedImage?.width,
    selectedImage?.height,
    adjustments.guidedPerspective?.lines,
    adjustments.transformVertical,
    adjustments.transformHorizontal,
    adjustments.transformRotate,
    adjustments.transformAspect,
    adjustments.transformScale,
    adjustments.transformXOffset,
    adjustments.transformYOffset,
  ]);

  return { forwardH, invH };
}
