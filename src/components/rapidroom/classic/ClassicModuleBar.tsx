import clsx from 'clsx';
import { useTranslation } from 'react-i18next';

interface ClassicModuleBarProps {
  activeView: 'library' | 'editor';
  developDisabled: boolean;
  onLibrary(): void;
  onDevelop(): void;
}

/**
 * The Classic workspace's top bar: the Library and Develop modules as text tabs on black,
 * separated by thin rules, the active module in white. The standard layout has no such bar.
 */
export default function ClassicModuleBar({ activeView, developDisabled, onLibrary, onDevelop }: ClassicModuleBarProps) {
  const { t } = useTranslation();
  const tab = (view: 'library' | 'editor', label: string, onClick: () => void, disabled = false) => (
    <button
      aria-current={activeView === view ? 'page' : undefined}
      className={clsx('classic-module-tab', disabled && 'disabled:opacity-40')}
      disabled={disabled}
      onClick={onClick}
    >
      {label}
    </button>
  );
  return (
    <nav
      aria-label={t('lightroomWorkspace.modules')}
      className="classic-module-bar lights-out-chrome h-9 shrink-0 flex items-center justify-end"
    >
      {tab('library', t('lightroomWorkspace.library'), onLibrary)}
      {tab('editor', t('lightroomWorkspace.develop'), onDevelop, developDisabled)}
    </nav>
  );
}
