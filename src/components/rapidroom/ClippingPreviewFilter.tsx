import { ClippingPreviewMode, clippingTransferTable } from '../../utils/rapidroom/clippingPreview';

export const CLIPPING_PREVIEW_FILTER_ID = 'rapidroom-clipping-preview';

interface ClippingPreviewFilterProps {
  mode: ClippingPreviewMode;
}

// Display-only SVG component-transfer filter used on the non-WGPU preview path.
// Uses sRGB interpolation and a 256-entry discrete LUT (one entry per 8-bit channel
// value, widened for JPEG error) without CPU pixel readback.
export default function ClippingPreviewFilter({ mode }: ClippingPreviewFilterProps) {
  const tableValues = clippingTransferTable(mode);
  return (
    <defs>
      <filter id={CLIPPING_PREVIEW_FILTER_ID} colorInterpolationFilters="sRGB" x="0%" y="0%" width="100%" height="100%">
        <feComponentTransfer>
          <feFuncR type="discrete" tableValues={tableValues} />
          <feFuncG type="discrete" tableValues={tableValues} />
          <feFuncB type="discrete" tableValues={tableValues} />
          <feFuncA type="identity" />
        </feComponentTransfer>
      </filter>
    </defs>
  );
}
