import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';
import { useEditorStore } from '../../store/useEditorStore';
import { useProcessStore } from '../../store/useProcessStore';
import HistoryPanel from '../rapidroom/history/HistoryPanel';
import PresetsPanel from '../rapidroom/presets/PresetsPanel';

interface Props {
  children: ReactNode;
  onNavigateToCommunity(): void;
  onZoom(zoom: number, fit?: boolean): void;
}

export default function LightroomSidebar({ children, onNavigateToCommunity, onZoom }: Props) {
  const { t } = useTranslation();
  const { selectedImage, finalPreviewUrl, ready } = useEditorStore(
    useShallow((s) => ({
      selectedImage: s.selectedImage,
      finalPreviewUrl: s.finalPreviewUrl,
      ready: !!s.selectedImage?.isReady && !s.isSliderDragging && !s.previewOverride && !s.showOriginal,
    })),
  );
  const path = selectedImage?.path;
  const thumbnail = useProcessStore((s) => (path ? s.thumbnails[path] : undefined));
  return (
    <div className="h-full overflow-y-auto custom-scrollbar text-sm" data-workspace="lightroom-sidebar">
      <details open className="border-b border-surface">
        <summary className="px-3 py-2 font-semibold cursor-pointer">{t('lightroomWorkspace.navigator')}</summary>
        <div className="px-3 pb-3">
          {(finalPreviewUrl || thumbnail || selectedImage?.thumbnailUrl) && (
            <img
              src={finalPreviewUrl || thumbnail || selectedImage?.thumbnailUrl}
              alt="Navigator"
              className="w-full h-36 object-contain bg-black/30"
            />
          )}
          <div className="flex justify-between gap-2 mt-2">
            <button onClick={() => onZoom(0, true)} disabled={!ready}>
              {t('lightroomWorkspace.fit')}
            </button>
            <button onClick={() => onZoom(1)} disabled={!ready}>
              100%
            </button>
            <button onClick={() => onZoom(2)} disabled={!ready}>
              200%
            </button>
          </div>
        </div>
      </details>
      <details open className="border-b border-surface">
        <summary className="px-3 py-2 font-semibold cursor-pointer">{t('lightroomWorkspace.presets')}</summary>
        <div className="h-80">
          <PresetsPanel onNavigateToCommunity={onNavigateToCommunity} />
        </div>
      </details>
      <details open className="border-b border-surface">
        <summary className="px-3 py-2 font-semibold cursor-pointer">{t('lightroomWorkspace.snapshotsHistory')}</summary>
        <div className="h-96">
          <HistoryPanel />
        </div>
      </details>
      <details className="border-b border-surface">
        <summary className="px-3 py-2 font-semibold cursor-pointer">{t('lightroomWorkspace.collections')}</summary>
        <div className="h-64">{children}</div>
      </details>
    </div>
  );
}
