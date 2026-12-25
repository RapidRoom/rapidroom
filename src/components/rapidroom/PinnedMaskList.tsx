// The Masks panel's list of masks, pinned above the mask's sections while they scroll, after
// Greycard's Adjustments list (docs/guide/masks.md "The Masks tab", panel/mask.slint at
// 787755d9a8). It holds about six rows, fewer in a short window, before it scrolls inside
// itself, and its title folds it to one line that names what is being edited.
import { useState, type ReactNode } from 'react';
import { ChevronDown, ChevronRight } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import Text from '../ui/Text';
import { TextColors, TextVariants } from '../../types/typography';

const FOLD_KEY = 'rapidroom.masks.listFolded';

// The list stays above the sections and only they scroll. Neither this frame nor the rows may be
// positioned: WebKit can lose the painted layer of a `sticky` or `relative` frame when masks are
// added or deleted, which leaves black areas (#949), and `relative` rows make the list jump to the
// top after a component is dropped at its end. Both frames are children of the panel's padded
// column. If a short panel cannot hold the list and a few sliders, the column scrolls.
export const PINNED_MASK_LIST_CLASS = 'shrink-0 -mx-3 -mt-3 px-3 pt-3 pb-1';
export const MASK_SECTIONS_CLASS = 'flex-1 min-h-40 overflow-y-auto overflow-x-hidden -mx-3 -mb-3 px-3 pb-3';

const readFolded = () => {
  try {
    return globalThis.localStorage?.getItem(FOLD_KEY) === '1';
  } catch {
    return false;
  }
};

const writeFolded = (folded: boolean) => {
  try {
    globalThis.localStorage?.setItem(FOLD_KEY, folded ? '1' : '0');
  } catch {
    // Remembering the fold is a convenience only.
  }
};

export default function PinnedMaskList({
  title,
  editing,
  actions,
  children,
}: {
  title: string;
  editing: string | null;
  actions?: ReactNode;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const [folded, setFolded] = useState(readFolded);
  const toggle = () =>
    setFolded((was) => {
      writeFolded(!was);
      return !was;
    });

  return (
    <>
      <div className="group flex items-center gap-2 mb-2">
        <button
          type="button"
          className="flex items-center gap-1 flex-1 min-w-0 text-left"
          aria-expanded={!folded}
          data-tooltip={folded ? t('editor.masks.list.unfold') : t('editor.masks.list.fold')}
          onClick={(e) => {
            e.stopPropagation();
            toggle();
          }}
        >
          <Text as="span" color={TextColors.secondary} className="shrink-0 flex">
            {folded ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
          </Text>
          <Text as="span" variant={TextVariants.heading} className="shrink-0">
            {title}
          </Text>
          {folded && editing && (
            <Text as="span" color={TextColors.secondary} className="truncate min-w-0">
              {`· ${editing}`}
            </Text>
          )}
        </button>
        {actions}
      </div>
      {!folded && (
        <div
          data-testid="pinned-mask-list-rows"
          className="overflow-y-auto overflow-x-hidden"
          style={{ maxHeight: 'min(15rem, 30vh)' }}
        >
          {children}
        </div>
      )}
    </>
  );
}
