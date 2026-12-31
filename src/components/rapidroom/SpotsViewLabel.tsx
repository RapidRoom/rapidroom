import { AnimatePresence, motion } from 'framer-motion';
import { useTranslation } from 'react-i18next';

// Names the view, so that an all-black photo does not read as a broken one.
export default function SpotsViewLabel({ active }: { active: boolean }) {
  const { t } = useTranslation();
  return (
    <AnimatePresence>
      {active && (
        <motion.div
          key="spots-view-label"
          initial={{ opacity: 0, y: -4 }}
          animate={{ opacity: 1, y: 0 }}
          exit={{ opacity: 0, y: -4 }}
          transition={{ duration: 0.12 }}
          className="pointer-events-none absolute top-3 left-1/2 -translate-x-1/2 z-50 rounded-full bg-black/75 px-3 py-1 text-xs text-white shadow-lg whitespace-nowrap ring-1 ring-white/20"
        >
          {t('editor.spots.visualize')}
        </motion.div>
      )}
    </AnimatePresence>
  );
}
