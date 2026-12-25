import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { ChevronDown } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Invokes } from '../../../types/invokes';
import { DEFAULT_PRINT_PROFILE, PrintProfileOptions } from '../../../utils/rapidroom/printProfile';

interface Props {
  value: PrintProfileOptions | null;
  onChange(value: PrintProfileOptions | null): void;
  /** The profile to offer while none is in use, and where to keep one that was chosen. */
  lastChosen?: PrintProfileOptions | null;
  onChosen?(value: PrintProfileOptions): void;
  proof?: boolean;
  disabled?: boolean;
  renderError?: string | null;
  selectionGeneration?: number;
}

export default function PrintProfileControl({
  value,
  onChange,
  lastChosen = null,
  onChosen,
  proof = false,
  disabled = false,
  renderError,
  selectionGeneration = 0,
}: Props) {
  const { t } = useTranslation();
  const [chosen, setChosen] = useState<PrintProfileOptions>(value ?? lastChosen ?? DEFAULT_PRINT_PROFILE);
  const [error, setError] = useState<string | null>(null);
  const [draftPath, setDraftPath] = useState(chosen.profilePath);
  const [busy, setBusy] = useState(false);
  const request = useRef(0);
  const focused = useRef<Element | null>(null);
  const options = value ?? chosen;
  useLayoutEffect(() => {
    request.current += 1;
    setBusy(false);
    return () => {
      request.current += 1;
    };
  }, [value, selectionGeneration]);
  // Disabling the fieldset drops keyboard focus to the page.
  useEffect(() => {
    if (busy) return;
    if (document.activeElement === document.body) (focused.current as HTMLElement | null)?.focus();
    focused.current = null;
  }, [busy]);

  async function validate(next: PrintProfileOptions, enable: boolean) {
    const id = ++request.current;
    focused.current = document.activeElement;
    setBusy(true);
    setError(null);
    try {
      await invoke(Invokes.ValidatePrintProfile, { options: next, proof });
      if (id !== request.current) return;
      setChosen(next);
      onChosen?.(next);
      setDraftPath(next.profilePath);
      if (enable) onChange(next);
      else if (value !== null) onChange(null);
    } catch (err) {
      if (id === request.current) setError(String(err));
    } finally {
      if (id === request.current) setBusy(false);
    }
  }

  async function choose() {
    try {
      const path = await open({ multiple: false, filters: [{ name: 'ICC profile', extensions: ['icc', 'icm'] }] });
      if (typeof path === 'string') await validate({ ...options, profilePath: path }, value !== null);
    } catch (err) {
      setError(String(err));
    }
  }

  return (
    <fieldset disabled={disabled || busy} className="space-y-2 text-xs" onKeyDown={(event) => event.stopPropagation()}>
      <label className="flex items-center gap-2">
        <input
          type="checkbox"
          checked={value !== null}
          disabled={!options.profilePath}
          onChange={(event) => {
            if (event.target.checked) void validate(options, true);
            else {
              request.current += 1;
              onChange(null);
              setError(null);
            }
          }}
        />
        {proof ? t('printProof.enabled') : t('printProof.exportEnabled')}
      </label>
      <button
        type="button"
        className="w-full px-2 py-1.5 rounded bg-surface hover:bg-card-active text-left truncate"
        onClick={() => void choose()}
        title={options.profilePath}
      >
        {options.profilePath.split(/[\\/]/).pop() || t('printProof.chooseProfile')}
      </button>
      <div className="flex gap-1">
        <input
          aria-label={t('printProof.profilePath')}
          className="min-w-0 flex-1 bg-surface rounded p-1"
          value={draftPath}
          onChange={(event) => setDraftPath(event.target.value)}
        />
        <button
          type="button"
          className="rounded bg-surface px-2 py-1"
          disabled={!draftPath.trim()}
          onClick={() => void validate({ ...options, profilePath: draftPath }, value !== null)}
        >
          {t('printProof.useProfile')}
        </button>
      </div>
      <label className="flex justify-between items-center gap-2">
        {t('printProof.intent')}
        <span className="relative">
          <select
            className="appearance-none rounded border border-border-color bg-surface p-1 pr-5 text-text-primary"
            value={options.intent}
            onChange={(event) =>
              void validate({ ...options, intent: event.target.value as PrintProfileOptions['intent'] }, value !== null)
            }
            disabled={!options.profilePath}
          >
            <option value="relative">{t('printProof.relative')}</option>
            <option value="perceptual">{t('printProof.perceptual')}</option>
          </select>
          <ChevronDown
            aria-hidden="true"
            size={14}
            className="pointer-events-none absolute right-1 top-1/2 -translate-y-1/2"
          />
        </span>
      </label>
      <label className="flex items-center gap-2">
        <input
          type="checkbox"
          checked={options.blackPointCompensation}
          disabled={!options.profilePath}
          onChange={(event) =>
            void validate({ ...options, blackPointCompensation: event.target.checked }, value !== null)
          }
        />
        {t('printProof.bpc')}
      </label>
      {proof && (
        <>
          <label className="flex items-center gap-2" data-tooltip={t('printProof.gamutWarningTooltip')}>
            <input
              type="checkbox"
              checked={!!options.gamutWarning}
              disabled={!options.profilePath}
              onChange={(event) => void validate({ ...options, gamutWarning: event.target.checked }, value !== null)}
            />
            {t('printProof.gamutWarning')}
          </label>
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={!!options.simulatePaper}
              disabled={!options.profilePath}
              onChange={(event) => void validate({ ...options, simulatePaper: event.target.checked }, value !== null)}
            />
            {t('printProof.simulatePaper')}
          </label>
        </>
      )}
      <p className="text-text-secondary">{proof ? t('printProof.viewOnly') : t('printProof.exportFormats')}</p>
      {(error || renderError) && (
        <p role="alert" className="text-red-400 break-words">
          {error || renderError}
        </p>
      )}
    </fieldset>
  );
}
