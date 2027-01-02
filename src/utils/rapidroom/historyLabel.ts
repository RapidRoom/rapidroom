import i18n from 'i18next';
import { INITIAL_ADJUSTMENTS } from '../adjustments';
import { displayMaskName, storedMaskTypeName } from './maskDisplayName';

// History steps are saved with an English text (editHistory.ts, `.rrhistory`). This puts it into the
// language of the app when it is shown, so that saved steps and a language change work too. What it
// doesn't know (preset names, the AI's own words) stays as it is.

const FIXED: Record<string, string> = {
  Adjustment: 'history.labels.adjustment',
  'AI: Auto adjustments': 'history.labels.aiAuto',
  'AI: Background completion': 'history.labels.aiBackground',
  'AI: Reset adjustments': 'history.labels.aiReset',
  'Auto adjustments': 'commandPalette.autoAdjustments',
  'Auto lens correction': 'modals.copyPaste.groups.lensCorrection',
  'Auto lens correction (Library)': 'history.labels.autoLensLibrary',
  'Baseline Exposure': 'settings.processing.preprocessing.baselineExposure',
  'Camera Exposure Compensation': 'history.labels.cameraExposureCompensation',
  'Crop cleared': 'history.labels.cropCleared',
  'Edited outside History': 'history.labels.editedOutside',
  'Imported edits': 'editor.history.imported',
  'Import XMP Adjustments': 'contextMenus.editor.importXmpAdjustments',
  'Initial state': 'history.initial',
  'Lightroom: Develop': 'history.labels.lightroomDevelop',
  'Match Look': 'matchLook.title',
  'Paste / Sync (Library)': 'history.labels.pasteSyncLibrary',
  'Paste adjustments': 'contextMenus.editor.pasteAdjustments',
  Rating: 'contextMenus.editor.rating',
  'Redo (Library)': 'history.labels.redoLibrary',
  'Reset (Library)': 'history.labels.resetLibrary',
  'Reset adjustments': 'contextMenus.editor.resetAdjustments',
  'Tool Visibility': 'history.labels.toolVisibility',
  'Undo (Library)': 'history.labels.undoLibrary',
  Video: 'video.mediaPool.kinds.video',
};

/** Where the names of the adjustments are, in this order. */
const PLACES = [
  'adjustments.basic',
  'adjustments.color',
  'adjustments.details',
  'adjustments.effects',
  'adjustments.curves',
  'adjustments.color.grading',
  'editor.masks.params',
  'modals.copyPaste.groups',
];

const GROUP = 'modals.copyPaste.groups';
const [LENS, NOISE, VIGNETTE, GRAIN] = [
  `${GROUP}.lensCorrection`,
  'adjustments.details.noiseReduction',
  'adjustments.effects.vignette',
  'adjustments.effects.grain',
];
const [CENTRE, LUT, BW] = ['adjustments.details.centre', `${GROUP}.lut`, 'adjustments.color.monochrome.blackWhite'];
const [ABERRATION, TRANSFORM] = [`${GROUP}.chromaticAberration`, 'lightroomWorkspace.transform'];
const calibration = (color: string, value: string) => [
  `adjustments.color.calibration.colors.${color}`,
  `adjustments.color.calibration.${value}`,
];

/** Names that the app shows as "group: value", or under another key than the adjustment's own. */
const NAMES: Record<string, string | string[]> = {
  aidenoise: 'adjustments.details.aiDenoise',
  aidenoiseamount: 'adjustments.details.aiDenoise',
  aidenoiseenabled: 'adjustments.details.aiDenoise',
  aidenoisemix: 'adjustments.details.aiDenoise',
  aipatches: 'editor.ai.generativeEditTitle',
  aiupscaleenabled: 'adjustments.details.aiUpscale',
  aspectratio: 'editor.crop.aspectRatioHeading',
  autolateralca: ABERRATION,
  baselineexposure: 'settings.processing.preprocessing.baselineExposure',
  bluehue: calibration('blue', 'hue'),
  bluesaturation: calibration('blue', 'saturation'),
  centré: CENTRE,
  centréx: CENTRE,
  centréy: CENTRE,
  centrécenter: CENTRE,
  chromaticaberrationblueyellow: [ABERRATION, 'adjustments.details.blueYellow'],
  'chromaticaberrationblue/yellow': [ABERRATION, 'adjustments.details.blueYellow'],
  chromaticaberrationredcyan: [ABERRATION, 'adjustments.details.redCyan'],
  'chromaticaberrationred/cyan': [ABERRATION, 'adjustments.details.redCyan'],
  colornoisereduction: [NOISE, 'adjustments.details.color'],
  crop: 'lightroomWorkspace.crop',
  fliphorizontal: 'video.inspector.flipHorizontal',
  flipvertical: 'video.inspector.flipVertical',
  fogamount: 'adjustments.effects.fog',
  fogenabled: 'adjustments.effects.fog',
  flareamount: 'adjustments.effects.lightFlares',
  glowamount: 'adjustments.effects.glow',
  grainamount: GRAIN,
  grainroughness: [GRAIN, 'adjustments.effects.roughness'],
  grainsize: [GRAIN, 'adjustments.effects.size'],
  greenhue: calibration('green', 'hue'),
  greensaturation: calibration('green', 'saturation'),
  halationamount: 'adjustments.effects.halation',
  hsl: 'adjustments.color.colorMixer',
  enablelensdistortion: LENS,
  enablelenstca: LENS,
  enablelensvignette: LENS,
  lensbluramount: 'adjustments.effects.lensBlur',
  lensblurenabled: 'adjustments.effects.lensBlur',
  lensblurdiffusion: ['adjustments.effects.lensBlur', 'adjustments.effects.lensDiffusion'],
  lensblurshape: 'adjustments.effects.bokehShape',
  lensdistortion: LENS,
  lensdistortionamount: LENS,
  lensdistortionenabled: LENS,
  lensdistortionparams: LENS,
  lenscorrectionmode: LENS,
  lensmaker: LENS,
  lensmodel: LENS,
  lensnozoomout: LENS,
  lensscale: LENS,
  lenstca: LENS,
  lenstcaamount: LENS,
  lenstcaenabled: LENS,
  lensvignette: LENS,
  lensvignetteamount: LENS,
  lensvignetteenabled: LENS,
  lumanoisereduction: [NOISE, 'adjustments.details.luminance'],
  lut: LUT,
  lutdata: LUT,
  lutintensity: LUT,
  lutname: LUT,
  lutpath: LUT,
  lutsize: LUT,
  masks: 'lightroomWorkspace.masks',
  matchcamera: 'adjustments.basic.cameraMatch',
  matchcameraamount: 'adjustments.basic.cameraMatchAmount',
  cameraprofile: 'adjustments.basic.cameraProfile',
  cameraprofileamount: 'adjustments.basic.cameraProfileAmount',
  mode: 'editor.masks.brush.mode',
  monochromeenabled: BW,
  'b&wfilm': [BW, 'adjustments.color.monochrome.film'],
  'b&wfilter': [BW, 'adjustments.color.monochrome.filter'],
  'b&wmix': 'adjustments.color.monochrome.mix',
  'black&white': BW,
  cameraexposurecompensation: 'history.labels.cameraExposureCompensation',
  monochromefilm: [BW, 'adjustments.color.monochrome.film'],
  monochromefilterhue: [BW, 'adjustments.color.monochrome.filter'],
  monochromefilterstrength: [BW, 'adjustments.color.monochrome.filter'],
  monochromemix: 'adjustments.color.monochrome.mix',
  monochrometoning: [BW, 'adjustments.color.monochrome.toning'],
  motionbluramount: 'adjustments.effects.motionBlur',
  negativeconversionenabled: 'adjustments.details.negativeConversion',
  opacity: 'editor.masks.settings.opacity',
  orientationsteps: 'editor.crop.orientationHeading',
  pixelateamount: 'adjustments.effects.pixelate',
  pointcolor: 'pointColor.title',
  rating: 'contextMenus.editor.rating',
  redhue: calibration('red', 'hue'),
  redsaturation: calibration('red', 'saturation'),
  relightenabled: 'adjustments.effects.relight',
  relightlights: 'adjustments.effects.relight',
  rotation: 'editor.crop.rotationHeading',
  shadowstint: ['adjustments.color.calibration.shadows', 'adjustments.color.calibration.tint'],
  shakereductionenabled: 'adjustments.details.shakeReduction',
  sharpnessthreshold: ['adjustments.details.sharpness', 'adjustments.details.threshold'],
  tonecurve: 'lightroomWorkspace.curve',
  toolvisibility: 'history.labels.toolVisibility',
  video: 'video.mediaPool.kinds.video',
  vignetteamount: VIGNETTE,
  vignettecenter: VIGNETTE,
  vignettecenterx: VIGNETTE,
  vignettecentery: VIGNETTE,
  vignettefeather: [VIGNETTE, 'adjustments.effects.feather'],
  vignettemidpoint: [VIGNETTE, 'adjustments.effects.midpoint'],
  vignetteroundness: [VIGNETTE, 'adjustments.effects.roundness'],
};

/** Settings of these tools have names that say little alone ("Start"): the tool's name stands in front. */
const TOOLS: Record<string, string> = {
  aiDenoise: 'adjustments.details.aiDenoise',
  aiUpscale: 'adjustments.details.aiUpscale',
  curve: 'lightroomWorkspace.curve',
  fog: 'adjustments.effects.fog',
  importedLightroomCurves: 'lightroomWorkspace.curve',
  lensBlur: 'adjustments.effects.lensBlur',
  lut: LUT,
  motionBlur: 'adjustments.effects.motionBlur',
  negative: 'adjustments.details.negativeConversion',
  nestedLookCurves: 'lightroomWorkspace.curve',
  relight: 'adjustments.effects.relight',
  transform: TRANSFORM,
};

// Only for real settings: the assistant's "Relight Portrait" is not one.
const SETTINGS = new Set(Object.keys(INITIAL_ADJUSTMENTS).map((key) => key.toLowerCase()));

// The keys are put together here, so TypeScript can't check them; the test does.
const t = i18n.t.bind(i18n) as unknown as (key: string, options?: Record<string, unknown>) => string;

const nameOf = (name: string): string => {
  const camel = name.replace(/ /g, '').replace(/^./, (letter) => letter.toLowerCase());
  // Own properties only: a name may be "Constructor".
  const known = Object.hasOwn(NAMES, camel.toLowerCase()) ? NAMES[camel.toLowerCase()] : undefined;
  if (known) return typeof known === 'string' ? t(known) : known.map((key) => t(key)).join(': ');
  const key = PLACES.map((place) => `${place}.${camel}`).find((candidate) => i18n.exists(candidate));
  // Some places also have groups of names.
  const found: unknown = key && t(key, { returnObjects: true });
  const own = typeof found === 'string' && found ? found : undefined;
  const tool = SETTINGS.has(camel.toLowerCase())
    ? Object.keys(TOOLS).find((prefix) => new RegExp(`^${prefix}(?![a-z])`).test(camel))
    : undefined;
  if (!tool) return own ?? name;
  return own && own !== t(TOOLS[tool]) ? `${t(TOOLS[tool])}: ${own}` : t(TOOLS[tool]);
};

const channelOf = (name: string) => {
  const mixer = `adjustments.color.mixerColors.${name.toLowerCase()}s`;
  return i18n.exists(mixer) ? t(mixer) : nameOf(name);
};

const NUMBER = String.raw`(?:—|[+-]?\d+(?:\.\d+)?)(?: K)?`;
const VALUE = new RegExp(String.raw`^(.+?) (${NUMBER} → ${NUMBER}|[+-]?\d+(?:\.\d+)?(?: K)?)$`);
const GROUPS = ['HSL', 'Color Grading', 'Color Calibration'];

const lastPart = (part: string, isChannel: boolean): string => {
  if (part === 'mask area') return t('history.labels.maskArea');
  if (part === 'remove component') return t('history.labels.removePart');
  if (part === 'AI selection') return t('editor.masks.aiTitle');
  const added = /^add ([a-z-]+)$/.exec(part)?.[1];
  if (added) return t('history.labels.addPart', { name: storedMaskTypeName(added) });
  // A renamed mask: what follows is the new name.
  if (part.startsWith('Name ')) return `${nameOf('Name')}${part.slice(4)}`;
  const [, valueName, value] = VALUE.exec(part) ?? [];
  if (valueName) return `${nameOf(valueName)} ${value}`;
  const [, switched, state] = /^(.+) (on|off)$/.exec(part) ?? [];
  // Only after a name known here: the assistant's own words may end in "on" too.
  if (switched && nameOf(switched) !== switched) return t(`history.labels.${state}`, { name: nameOf(switched) });
  return isChannel ? channelOf(part) : nameOf(part);
};

const change = (text: string): string => {
  const [, action, mask] = /^(Add|Delete) mask: (.*)$/.exec(text) ?? [];
  if (action) return t(`history.labels.${action.toLowerCase()}Mask`, { name: displayMaskName(mask) });
  const ratio = /^Crop (\d.*)$/.exec(text)?.[1];
  if (ratio) return `${t('lightroomWorkspace.crop')} ${ratio}`;
  const channel = /^Tone curve \((.+)\)$/.exec(text)?.[1];
  if (channel) return `${t('lightroomWorkspace.curve')} (${t(`adjustments.curves.channels.${channel.toLowerCase()}`)})`;
  const parts = text.split(': ');
  return parts
    .map((part, index) => {
      const isChannel = parts[index - 1] === 'HSL';
      if (index === parts.length - 1) return lastPart(part, isChannel);
      if (isChannel) return channelOf(part);
      // In front of the others stands a mask's name.
      return index > 0 || GROUPS.includes(part) ? nameOf(part) : displayMaskName(part);
    })
    .join(': ');
};

const NAMED = ['preset', 'style', 'snapshot'] as const;
const prefixOf = (kind: (typeof NAMED)[number], translate: typeof t) =>
  kind === 'snapshot'
    ? translate('editor.snapshots.historyLabel', { name: '' })
    : `${translate(`editor.presets.types.${kind}`)}: `;
// Some of these steps are stored in the language that the app had at the time.
let storedPrefixes: Array<[(typeof NAMED)[number], string]> | undefined;

/** A step that carries a name the user typed. The name stays as it is. */
const namedStep = (label: string): string | null => {
  const [, ai = '', text] = /^(AI: )?(.*)$/s.exec(label)!;
  storedPrefixes ??= Object.keys(i18n.options.resources ?? {}).flatMap((language) => {
    const then = i18n.getFixedT(language) as unknown as typeof t;
    return NAMED.map((kind): [(typeof NAMED)[number], string] => [kind, prefixOf(kind, then)]);
  });
  const [kind, prefix] = storedPrefixes.find(([, start]) => text.startsWith(start)) ?? [];
  if (!kind) return null;
  return `${ai}${prefixOf(kind, t)}${text.slice(prefix!.length)}`;
};

export function displayHistoryLabel(label: string): string {
  if (!i18n.isInitialized || i18n.language?.startsWith('en')) return label;
  if (Object.hasOwn(FIXED, label)) return t(FIXED[label]);
  const masks = /^AI: Masks: (.*)$/s.exec(label);
  if (masks) return t('history.labels.aiMasks', { name: masks[1] });
  const generated = /^AI: Generate (.+) (map|mask)$/s.exec(label);
  if (generated)
    return t(generated[2] === 'map' ? 'history.labels.aiGenerateMap' : 'history.labels.aiGenerateMask', {
      name: generated[1],
    });
  const named = namedStep(label);
  if (named !== null) return named;
  const [, isAi = '', changes, more] = /^(AI: )?(.*?)(?: \(\+(\d+) more\))?$/s.exec(label)!;
  // Several stored names can have one name here, such as the parts of the lens correction.
  const shown = [...new Set(changes.split(', ').map(change))].join(', ');
  return `${isAi}${shown}${more ? ` ${t('history.labels.more', { number: more })}` : ''}`;
}
