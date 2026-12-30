import { useRef, useState } from 'react';
import { Printer } from 'lucide-react';
import clsx from 'clsx';
import { useTranslation } from 'react-i18next';
import { useEditorStore } from '../../../store/useEditorStore';
import { useOsPlatform } from '../../../hooks/useOsPlatform';
import { globalImageCache } from '../../../utils/ImageLRUCache';
import type { PrintProfileOptions } from '../../../utils/rapidroom/printProfile';
import { ToolbarMenu, useMenuDismiss } from '../../panel/editor/ToolbarMenu';
import PrintProfileControl from './PrintProfileControl';

/**
 * Switches the editor between the photo and its printer/paper soft proof. The
 * proof is view state only: it never reaches adjustments, sidecars, Undo or
 * exports. Frames rendered for the other mode are dropped, and their blob URLs
 * are released unless the photo cache still owns them.
 */
export function setSoftProof(value: PrintProfileOptions | null) {
  const state = useEditorStore.getState();
  if (value === state.softProof) return;
  const stale = [state.finalPreviewUrl, state.interactivePatch?.url, state.uncroppedAdjustedPreviewUrl].filter(
    (url): url is string => !!url?.startsWith('blob:') && !globalImageCache.isProtected(url),
  );
  state.setEditor({
    softProof: value,
    softProofError: null,
    interactivePatch: null,
    finalPreviewUrl: null,
    uncroppedAdjustedPreviewUrl: null,
  });
  window.setTimeout(() => {
    const current = useEditorStore.getState();
    const active = [current.finalPreviewUrl, current.interactivePatch?.url, current.uncroppedAdjustedPreviewUrl];
    for (const url of new Set(stale))
      if (!active.includes(url) && !globalImageCache.isProtected(url)) URL.revokeObjectURL(url);
  }, 500);
}

// Closing the menu, or leaving the Editor, unmounts the control that the profile was chosen in.
let lastChosen: PrintProfileOptions | null = null;

/** Editor toolbar entry for the soft proof. Linux only in phase 1. */
export default function SoftProofButton({ onKeyDown }: { onKeyDown(e: React.KeyboardEvent<HTMLButtonElement>): void }) {
  const { t } = useTranslation();
  const osPlatform = useOsPlatform();
  const softProof = useEditorStore((state) => state.softProof);
  const softProofError = useEditorStore((state) => state.softProofError);
  const [isOpen, setIsOpen] = useState(false);
  const containerRef = useRef<HTMLDivElement>(null);
  useMenuDismiss(containerRef, isOpen, setIsOpen);
  if (osPlatform !== 'linux') return null;

  return (
    <div className="relative" ref={containerRef}>
      <button
        type="button"
        aria-label={t('printProof.title')}
        aria-pressed={!!softProof}
        aria-expanded={isOpen}
        data-testid="soft-proof-menu"
        data-tooltip={softProofError ?? t('printProof.title')}
        className={clsx(
          'p-2 rounded-full transition-colors',
          softProofError
            ? 'bg-red-500/80 text-button-text'
            : softProof
              ? 'bg-accent text-button-text hover:bg-accent/90 hover:text-button-text'
              : 'bg-surface hover:bg-card-active text-text-primary',
        )}
        onClick={() => setIsOpen((open) => !open)}
        onKeyDown={onKeyDown}
      >
        <Printer size={20} />
      </button>
      <ToolbarMenu className="w-80 max-w-[calc(100vw-1.5rem)]" isOpen={isOpen}>
        <strong className="px-3">{t('printProof.title')}</strong>
        <div className="px-3 pb-1">
          <PrintProfileControl
            value={softProof}
            proof
            renderError={softProofError}
            onChange={setSoftProof}
            lastChosen={lastChosen}
            onChosen={(profile) => (lastChosen = profile)}
          />
        </div>
      </ToolbarMenu>
    </div>
  );
}
