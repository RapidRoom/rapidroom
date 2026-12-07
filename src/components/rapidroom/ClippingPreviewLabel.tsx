import { AnimatePresence, motion } from 'framer-motion';
import { useTranslation } from 'react-i18next';
import { useEditorStore } from '../../store/useEditorStore';

interface ClippingPreviewLabelProps {
  hidden?: boolean;
}

// Names the clipping threshold view while Alt is held during a tone drag, so an
// all-black or all-white canvas reads as unclipped rather than a broken render.
export default function ClippingPreviewLabel({ hidden = false }: ClippingPreviewLabelProps) {
  const { t } = useTranslation();
  const clippingPreview = useEditorStore((state) => state.clippingPreview);
  const visible = !hidden && clippingPreview !== null;

  return (
    <AnimatePresence>
      {visible && clippingPreview && (
        <motion.div
          key="clipping-preview-label"
          initial={{ opacity: 0, y: -4 }}
          animate={{ opacity: 1, y: 0 }}
          exit={{ opacity: 0, y: -4 }}
          transition={{ duration: 0.12 }}
          className="pointer-events-none absolute top-3 left-1/2 -translate-x-1/2 z-50 rounded-full bg-black/75 px-3 py-1 text-xs text-white shadow-lg whitespace-nowrap"
        >
          <span className="opacity-70">
            {clippingPreview.mode === 'highlights' ? t('editor.highlightClipping') : t('editor.shadowClipping')}
          </span>
          {clippingPreview.label && <span className="ml-1.5 font-medium">{clippingPreview.label}</span>}
        </motion.div>
      )}
    </AnimatePresence>
  );
}
