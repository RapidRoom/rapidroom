import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useEditorStore } from '../../../store/useEditorStore';
import CollapsibleSection from '../../ui/CollapsibleSection';
import { photoItems } from '../../panel/editor/ExifIcons';
import type { Exif } from '../../../utils/exif';

interface ClassicHistogramProps {
  showClipping?: boolean;
  onToggleClipping(): void;
  children: React.ReactNode;
}

/** A clipping-warning triangle for one corner of the scope. */
function ClippingTriangle({
  corner,
  active,
  label,
  onClick,
}: {
  corner: 'left' | 'right';
  active: boolean;
  label: string;
  onClick(): void;
}) {
  return (
    <button
      aria-label={label}
      aria-pressed={active}
      className={`classic-clip-triangle classic-clip-triangle-${corner}`}
      data-tooltip={label}
      onClick={onClick}
    >
      <svg viewBox="0 0 10 10" aria-hidden="true" focusable="false">
        <polygon points={corner === 'left' ? '0,0 10,0 0,10' : '0,0 10,0 10,10'} fill="currentColor" />
      </svg>
    </button>
  );
}

/**
 * Classic's histogram: a "Histogram" band, the scope on its darker grey with clipping triangles in
 * the top corners, and the shot's ISO, focal length, aperture and shutter underneath. RapidRoom has
 * one clipping overlay, so both triangles switch it.
 */
export default function ClassicHistogram({ showClipping = false, onToggleClipping, children }: ClassicHistogramProps) {
  const { t } = useTranslation();
  const [isOpen, setIsOpen] = useState(true);
  const exif = useEditorStore((state) => state.selectedImage?.exif);
  const items = photoItems((exif ?? {}) as Exif, t).filter((item) => item.value);
  const label = t(showClipping ? 'ui.waveform.tooltips.hideClipping' : 'ui.waveform.tooltips.showClipping');
  return (
    <CollapsibleSection
      title={t('ui.waveform.tooltips.histogram')}
      isOpen={isOpen}
      isContentVisible
      canToggleVisibility={false}
      compact
      onToggle={() => setIsOpen((open) => !open)}
    >
      <div className="classic-histogram">
        <div className="classic-histogram-plot">
          {children}
          <ClippingTriangle corner="left" active={showClipping} label={label} onClick={onToggleClipping} />
          <ClippingTriangle corner="right" active={showClipping} label={label} onClick={onToggleClipping} />
        </div>
        {items.length > 0 && (
          <div className="classic-exif-row" data-testid="classic-exif-row">
            {items.map(({ key, icon: Icon, value, tooltip }) => (
              <span key={key} className="classic-exif-item" data-tooltip={tooltip}>
                <Icon className="w-2.5 h-2.5" />
                {value}
              </span>
            ))}
          </div>
        )}
      </div>
    </CollapsibleSection>
  );
}
