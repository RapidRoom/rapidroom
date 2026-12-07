// Scopes weighed by the selected mask. Adapted from Greycard's note 189
// (from jessolmstead/greycard@01621b2525158c01f7532fd1616eff55aee6cd41, GPL-3.0-or-later).
import { ScanEye } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useEditorStore } from '../../../store/useEditorStore';
import { usableActivePanel, useUIStore } from '../../../store/useUIStore';
import { selectedScopeMask } from '../../../utils/rapidroom/scopeMask';

function useScopeMask() {
  const activePanel = useUIStore(usableActivePanel);
  const hasMask = useEditorStore((state) => selectedScopeMask(state, activePanel) !== null);
  const followsMask = useEditorStore((state) => state.scopesFollowMask);
  return { hasMask, followsMask };
}

/** Shown on the scope's toolbar while a mask is selected. */
export function ScopeMaskToggle() {
  const { t } = useTranslation();
  const { hasMask, followsMask } = useScopeMask();
  const setEditor = useEditorStore((state) => state.setEditor);
  if (!hasMask) return null;
  return (
    <>
      <button
        onClick={() => setEditor({ scopesFollowMask: !followsMask })}
        aria-pressed={followsMask}
        data-tooltip={
          followsMask ? t('ui.waveform.tooltips.scopeWholeImage') : t('ui.waveform.tooltips.scopeSelectedMask')
        }
        className={`relative flex items-center justify-center w-7 h-7 shrink-0 rounded-lg transition-colors duration-150 ${
          followsMask ? 'bg-accent text-button-text' : 'text-text-primary hover:bg-bg-tertiary'
        }`}
      >
        <ScanEye size={14} />
      </button>
      <div className="w-px h-5 bg-white/20 mx-1 shrink-0"></div>
    </>
  );
}

/** Says that the scope shows only the masked pixels, without hovering. */
export function ScopeMaskBadge() {
  const { t } = useTranslation();
  const { hasMask, followsMask } = useScopeMask();
  if (!hasMask || !followsMask) return null;
  return (
    <div className="absolute top-1.5 left-1.5 z-20 flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-black/50 text-[10px] font-medium text-white pointer-events-none">
      <ScanEye size={10} />
      {t('ui.waveform.maskBadge')}
    </div>
  );
}
