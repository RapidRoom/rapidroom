import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { Invokes } from '../../types/invokes';
import { refusesChange, useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';
import { Panel } from '../../types/ui';
import { getDefaultCurves, mergeActiveTools, type Adjustments, type Curves } from '../adjustments';
import { guardOfflineAppAction } from '../offlinePolicy';
import { mixPresetAdjustments } from '../presetAmount';
import { amendStep } from './replaceStep';

export const MATCH_LOOK_STEP = 'Match Look';
const TOOLS = { activeTools: { curves: true, colorPresence: true } };

type SetAdjustments = (update: (prev: Adjustments) => Adjustments, label?: string) => void;
/** What the backend answers: ordinary values, nothing that is kept beside them. */
interface Look {
  curves: Curves;
  saturation: number;
}

interface Applied {
  path: string;
  /** The picture the look comes from. */
  reference: string;
  look: Look;
  amount: number;
  /** The edit from before, and the History step that has the look. */
  base: Adjustments;
  step: Adjustments;
}

/** A match that still runs; it belongs to this photo. */
interface Working {
  path: string;
  reference: string;
}

interface MatchLookState {
  isPicking: boolean;
  working: Working | null;
  applied: Applied | null;
}

export const useMatchLook = create<MatchLookState>(() => ({ isPicking: false, working: null, applied: null }));

let isAmending = false;

/** The look that was just applied to the open photo; null as soon as anything else changed the edit. */
const current = (): Applied | null => {
  const { applied } = useMatchLook.getState();
  const { adjustments, selectedImage } = useEditorStore.getState();
  return applied?.step === adjustments && applied.path === selectedImage?.path ? applied : null;
};

useEditorStore.subscribe((state, previous) => {
  if (state.adjustments === previous.adjustments && state.selectedImage?.path === previous.selectedImage?.path) return;
  if (useMatchLook.getState().applied && !isAmending && !current()) useMatchLook.setState({ applied: null });
});

export const openMatchLook = () => {
  if (!guardOfflineAppAction('match_look') || refusesChange()) return;
  if (useEditorStore.getState().selectedImage?.isReady) useMatchLook.setState({ isPicking: true });
};

/** The curves and the Saturation make way for those of the look; everything else of the edit stays. */
const replaced = (base: Adjustments, look: Look): Partial<Adjustments> => ({
  curves: look.curves,
  curveMode: 'point',
  saturation: look.saturation,
  // Curves of a Lightroom import would be worked in again with the next parametric change.
  ...(base.importedLightroomCurves ? { importedLightroomCurves: false, nestedLookCurves: [] } : {}),
});

export const withLook = (base: Adjustments, look: Look, amount: number): Adjustments => {
  if (amount === 0) return { ...base };
  const mixed = mixPresetAdjustments({ adjustments: replaced(base, look), presetType: 'tool' }, amount, base, null);
  return { ...base, ...mixed, activeTools: mergeActiveTools(base, TOOLS) };
};

/** Puts the look into the edit. Changes of Amount, and another picture right after, stay in the same History step. */
const apply = (next: Omit<Applied, 'step' | 'path'>, setAdjustments: SetAdjustments) => {
  const before = current();
  const adjustments = withLook(next.base, next.look, next.amount);
  isAmending = true;
  try {
    if (!before || !amendStep(before.step, () => setAdjustments(() => adjustments)))
      setAdjustments(() => adjustments, MATCH_LOOK_STEP);
  } finally {
    isAmending = false;
  }
  const { adjustments: step, selectedImage } = useEditorStore.getState();
  useMatchLook.setState({ applied: selectedImage ? { ...next, path: selectedImage.path, step } : null });
};

export const matchLookOf = async (reference: string, setAdjustments: SetAdjustments) => {
  const { selectedImage, adjustments } = useEditorStore.getState();
  if (!selectedImage?.isReady || useMatchLook.getState().working?.path === selectedImage.path) return;
  const base = current()?.base ?? adjustments;
  const neutral = withLook(base, { curves: getDefaultCurves(), saturation: 0 }, 100);
  const working: Working = { path: selectedImage.path, reference };
  useMatchLook.setState({ isPicking: false, working });
  useUIStore.getState().setPanel(Panel.Adjustments);
  try {
    const look = await invoke<Look>(Invokes.MatchLook, {
      path: selectedImage.path,
      adjustments: neutral,
      reference,
    });
    const now = useEditorStore.getState();
    if (useMatchLook.getState().working !== working || now.selectedImage?.path !== selectedImage.path) return;
    if (now.adjustments !== adjustments) {
      toast.info(i18n.t('matchLook.changed'));
      return;
    }
    apply({ reference, look, amount: 100, base }, setAdjustments);
  } catch (error) {
    if (useMatchLook.getState().working !== working) return;
    if (useEditorStore.getState().selectedImage?.path !== selectedImage.path) return;
    const reason = String(error);
    // The backend ends the run when a photo is opened, also when it is this one again.
    if (reason.includes('cancelled')) toast.info(i18n.t('matchLook.changed'));
    else if (reason === 'unreadable picture') toast.error(i18n.t('export.watermark.unreadable'));
    else toast.error(i18n.t('matchLook.failed', { error: reason }));
  } finally {
    useMatchLook.setState((state) => (state.working === working ? { working: null } : state));
  }
};

/** Nothing is applied any more; the backend finishes on its own. */
export const cancelMatchLook = () => useMatchLook.setState({ working: null });

export const setMatchLookAmount = (amount: number, setAdjustments: SetAdjustments) => {
  const applied = current();
  if (!applied || applied.amount === amount) return;
  const { reference, look, base } = applied;
  apply({ reference, look, base, amount }, setAdjustments);
};
