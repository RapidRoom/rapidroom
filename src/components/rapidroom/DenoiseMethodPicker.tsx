import { useId, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { ChevronDown } from 'lucide-react';
import Dropdown, { OptionItem } from '../ui/Dropdown';

export interface DenoiseMethodOption<T extends string> extends OptionItem<T> {
  description: string;
  /** Listed under "More methods". */
  more?: boolean;
}

interface DenoiseMethodPickerProps<T extends string> {
  label: string;
  methods: Array<DenoiseMethodOption<T>>;
  value: T;
  disabled?: boolean;
  onChange: (method: T) => void;
}

/** Best and Fast; the other methods unfold in the same list and stay open while one is chosen. */
export default function DenoiseMethodPicker<T extends string>({
  label,
  methods,
  value,
  disabled,
  onChange,
}: DenoiseMethodPickerProps<T>) {
  const { t } = useTranslation();
  const aboutId = useId();
  const [wantsMore, setWantsMore] = useState(false);
  const chosen = methods.find((method) => method.value === value);
  const isMore = wantsMore || !!chosen?.more;
  const firstUsable = methods.find((method) => !method.more && !method.disabled);

  const toggle = () => {
    if (isMore && chosen?.more && firstUsable) onChange(firstUsable.value);
    setWantsMore(!isMore);
  };

  return (
    <>
      <Dropdown
        ariaLabel={label}
        describedBy={aboutId}
        options={methods.map((method) => ({ ...method, hidden: !isMore && method.more }))}
        value={value}
        disabled={disabled}
        onChange={onChange}
        footer={
          // Without a usable method above there is nothing to go back to.
          (!isMore || firstUsable) && (
            <button
              type="button"
              aria-expanded={isMore}
              onClick={toggle}
              // The list takes Space for a typed search.
              onKeyDown={(e) => {
                if (e.key === ' ') e.stopPropagation();
              }}
              className="mt-1 w-full flex items-center justify-between gap-2 px-3 py-1.5 rounded-md border-t border-border-color text-left text-sm text-text-secondary hover:bg-menu-hover"
            >
              {isMore ? t('modals.denoise.fewerMethods') : t('modals.denoise.moreMethods')}
              <ChevronDown size={16} className={isMore ? 'rotate-180' : ''} aria-hidden="true" />
            </button>
          )
        }
      />
      <p id={aboutId} className="text-xs text-text-secondary">
        {chosen?.description}
      </p>
    </>
  );
}
