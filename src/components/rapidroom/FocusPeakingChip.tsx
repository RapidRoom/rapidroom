import { AnimatePresence, motion } from 'framer-motion';
import { useTranslation } from 'react-i18next';

interface FocusPeakingChipProps {
  active: boolean;
}

export default function FocusPeakingChip({ active }: FocusPeakingChipProps) {
  const { t } = useTranslation();

  return (
    <AnimatePresence>
      {active && (
        <motion.div
          key="focus-peaking-chip"
          initial={{ opacity: 0, y: -4 }}
          animate={{ opacity: 1, y: 0 }}
          exit={{ opacity: 0, y: -4 }}
          transition={{ duration: 0.12 }}
          className="pointer-events-none absolute top-3 right-3 z-50 rounded-full bg-black/75 px-3 py-1 text-xs text-white shadow-lg whitespace-nowrap"
        >
          <span className="font-medium">{t('editor.focusPeaking')}</span>
        </motion.div>
      )}
    </AnimatePresence>
  );
}
