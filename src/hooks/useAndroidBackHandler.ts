import { useEffect } from 'react';
import { closeTopModal, useUIStore } from '../store/useUIStore';
import { useSettingsStore } from '../store/useSettingsStore';

type AndroidBackWindow = Window & { __handleAndroidBack?: () => void };

export function useAndroidBackHandler() {
  useEffect(() => {
    const osPlatform = useSettingsStore.getState().osPlatform;
    if (osPlatform !== 'android') return;

    const androidWindow = window as AndroidBackWindow;
    androidWindow.__handleAndroidBack = () => {
      if (closeTopModal()) return;

      const ui = useUIStore.getState();
      if (ui.lightroomImportCatalog) {
        ui.setUI({ lightroomImportCatalog: null });
        return;
      }
      if (ui.denoiseModalState.isOpen) {
        if (ui.denoiseModalState.isProcessing) return;
        ui.closeDenoiseModal();
        return;
      }

      window.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true, cancelable: true }),
      );
    };

    return () => {
      delete androidWindow.__handleAndroidBack;
    };
  }, []);
}
