export interface Coordinates {
  lat: number;
  lon: number;
  alt?: number | null;
}

/** `shortLink`: only the server of the link knows where it leads, and RapidRoom doesn't ask it. */
export type LocationError = 'shortLink' | 'link' | 'range' | 'unreadable';

export type ParsedLocation = Coordinates | { error: LocationError };

const NUMBER = String.raw`\d+(?:[.,]\d+)?`;
const DECIMAL = new RegExp(`^(${NUMBER})\\s*°?$`);
const MINUTES = new RegExp(`^(\\d+)(?:\\s*[°:]\\s*|\\s+)(${NUMBER})\\s*'?$`);
const SECONDS = new RegExp(`^(\\d+)(?:\\s*[°:]\\s*|\\s+)(\\d+)(?:\\s*[':]\\s*|\\s+)(${NUMBER})\\s*"?$`);

const toNumber = (text: string) => Number(text.replace(',', '.'));

const normalize = (text: string) =>
  text
    .replace(/[\s\u200b\u200e\u200f\ufeff]+/g, ' ')
    .replace(/[！-～]/g, (wide) => String.fromCharCode(wide.charCodeAt(0) - 0xfee0))
    .replace(/[−–—]/g, '-')
    .replace(/[º˚]|\bdeg\b\.?/gi, '°')
    .replace(/[′’‘´`ʹ]|\bmin\b\.?/gi, "'")
    .replace(/''|[″“”„ʺ]|\bsec\b\.?/gi, '"')
    .trim()
    .replace(/^[([](.*)[)\]]$/, '$1')
    .replace(/^lat(?:itude)?\b[\s:=]*(.+?)[\s,;]+(?:long?(?:itude)?|lng)\b[\s:=]*(.+)$/i, '$1; $2')
    .replace(/^(?:long?(?:itude)?|lng)\b[\s:=]*(.+?)[\s,;]+lat(?:itude)?\b[\s:=]*(.+)$/i, '$2; $1')
    .trim();

interface Angle {
  value: number;
  axis: 'lat' | 'lon' | null;
  isValid: boolean;
}

// O is east in German and Dutch, and west in the Romance languages.
const sideOf = (letter: string, language: string) => {
  if (letter !== 'O') return letter;
  if (/^(de|nl)\b/i.test(language)) return 'E';
  return /^(fr|es|it|pt|ca)\b/i.test(language) ? 'W' : null;
};

const parseAngle = (text: string, language: string): Angle | null => {
  const parts = /^(?:([NSEWO])\s*)?([+-])?\s*(.*?)\s*([NSEWO])?$/i.exec(text.trim());
  if (!parts) return null;
  const [, before, sign, body, after] = parts;
  if ((before && after) || (sign && (before || after))) return null;
  const letter = (before ?? after)?.toUpperCase();
  const side = letter ? sideOf(letter, language) : undefined;
  if (side === null) return null;
  // "48 8 13" without any mark could be anything.
  if (!side && /^\d+ /.test(body) && !/[°:'"]/.test(body)) return null;

  const found = DECIMAL.exec(body) ?? MINUTES.exec(body) ?? SECONDS.exec(body);
  if (!found) return null;
  const [degrees, minutes = 0, seconds = 0] = found.slice(1).map(toNumber);
  const value = degrees + minutes / 60 + seconds / 3600;
  return {
    value: sign === '-' || side === 'S' || side === 'W' ? -value : value,
    axis: side ? (side === 'N' || side === 'S' ? 'lat' : 'lon') : null,
    isValid: minutes < 60 && seconds < 60,
  };
};

const round = (value: number) => Math.round(value * 1e7) / 1e7;

const checked = (lat: number, lon: number, alt?: number): ParsedLocation =>
  Math.abs(lat) <= 90 && Math.abs(lon) <= 180
    ? { lat: round(lat), lon: round(lon), ...(alt === undefined ? {} : { alt }) }
    : { error: 'range' };

const LONGEST_TEXT = 200;

const parseText = (input: string, language: string): ParsedLocation => {
  if (input.length > LONGEST_TEXT) return { error: 'unreadable' };
  const text = normalize(input);
  // "48,137" is rather half of a location with a decimal comma than two whole degrees, and "12/30" a date.
  if (/^[+-]?\d+[,/][+-]?\d+$/.test(text)) return { error: 'unreadable' };
  const found = new Map<string, ParsedLocation>();
  for (const separator of text.matchAll(/\s*[,;/]\s*|\s+|(?<=[NSEWO])(?=[\d+-])|(?<=[\d°'"])(?=[NSEWO])/gi)) {
    const first = parseAngle(text.slice(0, separator.index), language);
    const second = parseAngle(text.slice(separator.index + separator[0].length), language);
    if (!first || !second || (first.axis && first.axis === second.axis)) continue;
    const isSwapped = first.axis === 'lon' || second.axis === 'lat';
    const [lat, lon] = isSwapped ? [second, first] : [first, second];
    const place: ParsedLocation = lat.isValid && lon.isValid ? checked(lat.value, lon.value) : { error: 'range' };
    found.set(JSON.stringify(place), place);
  }
  return found.size === 1 ? [...found.values()][0] : { error: 'unreadable' };
};

const PAIR = /^(?:loc:)?\s*([+-]?\d+(?:\.\d+)?)\s*[,\s]\s*([+-]?\d+(?:\.\d+)?)\s*(?:\(.*\))?$/;

const fromPair = (text: string | null | undefined, language: string): ParsedLocation | null => {
  if (!text) return null;
  const pair = PAIR.exec(text);
  if (pair) return checked(Number(pair[1]), Number(pair[2]));
  const place = parseText(text, language);
  return 'error' in place && place.error === 'unreadable' ? null : place;
};

const parseGeo = (input: string, language: string): ParsedLocation => {
  const [place, query] = input.slice(4).split('?');
  const point = /^([+-]?\d+(?:\.\d+)?),([+-]?\d+(?:\.\d+)?)(?:,([+-]?\d+(?:\.\d+)?))?(?:;.*)?$/.exec(place.trim());
  if (!point) return { error: 'unreadable' };
  const [lat, lon] = [Number(point[1]), Number(point[2])];
  // Android writes geo:0,0?q=… when the place is only in the search.
  const asked = lat === 0 && lon === 0 ? new URLSearchParams(query).get('q') : null;
  if (asked) return fromPair(asked, language) ?? { error: 'link' };
  return checked(lat, lon, point[3] === undefined ? undefined : Number(point[3]));
};

const decoded = (text: string) => {
  try {
    return decodeURIComponent(text.replace(/\+/g, ' '));
  } catch {
    return text;
  }
};

const firstOf = (url: URL, names: string[], language: string) => {
  for (const name of names) {
    const place = fromPair(url.searchParams.get(name), language);
    if (place) return place;
  }
  return null;
};

const fromGoogle = (url: URL, language: string) => {
  // The pin. The part after @ is only the middle of the map.
  const pins = new Map(
    [...url.pathname.matchAll(/!3d(-?\d+(?:\.\d+)?)!4d(-?\d+(?:\.\d+)?)/g)].map((pin) => [pin[0], pin]),
  );
  if (pins.size > 1) return null;
  for (const pin of pins.values()) return checked(Number(pin[1]), Number(pin[2]));
  const named = /\/maps\/(?:place|search)\/([^/@]+)/.exec(url.pathname);
  const middle = /\/@(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?)/.exec(url.pathname);
  return (
    fromPair(named && decoded(named[1]), language) ??
    firstOf(url, ['q', 'query', 'destination', 'daddr', 'viewpoint', 'cbll', 'll', 'center'], language) ??
    (middle && !url.pathname.includes('/dir/') ? checked(Number(middle[1]), Number(middle[2])) : null)
  );
};

const fromOpenStreetMap = (url: URL, language: string) => {
  const middle = /[#&]map=[\d.]+\/(-?\d+(?:\.\d+)?)\/(-?\d+(?:\.\d+)?)/.exec(url.hash);
  const pair = (lat: string, lon: string) =>
    fromPair(`${url.searchParams.get(lat) ?? ''},${url.searchParams.get(lon) ?? ''}`, language);
  return (
    pair('mlat', 'mlon') ??
    pair('lat', 'lon') ??
    firstOf(url, ['query'], language) ??
    (middle && !url.pathname.startsWith('/directions') ? checked(Number(middle[1]), Number(middle[2])) : null)
  );
};

const SHORT = /^(?:(?:maps\.)?app\.goo\.gl|goo\.gl|g\.co|maps\.apple)$/;

const parseLink = (url: URL, language: string): ParsedLocation => {
  const host = url.hostname.toLowerCase().replace(/^www\./, '');
  const isOpenStreetMap = /(?:^|\.)(?:openstreetmap|osm)\.[a-z]+$/.test(host);
  if (SHORT.test(host) || (isOpenStreetMap && url.pathname.startsWith('/go/'))) return { error: 'shortLink' };
  let place: ParsedLocation | null = null;
  if (isOpenStreetMap) place = fromOpenStreetMap(url, language);
  else if (host === 'maps.apple.com')
    place = firstOf(url, ['coordinate', 'daddr', 'll', 'q', 'center', 'sll'], language);
  else if (/(?:^|\.)google(?:\.[a-z]{2,3}){1,2}$/.test(host) && /^\/maps\b|^\/?$/.test(url.pathname))
    place = fromGoogle(url, language);
  return place ?? { error: 'link' };
};

/** Reads coordinates or a map link without any network request. */
export const parseLocation = (input: string, language = 'en'): ParsedLocation => {
  const text = input.trim();
  if (/^geo:/i.test(text)) return parseGeo(text, language);
  const isBareLink = /^[a-z\d-]+(?:\.[a-z\d-]+)+\//i.test(text) && /[a-z]{2,}\//i.test(text);
  if (/^https?:\/\//i.test(text) || isBareLink) {
    // `new URL` would join two links on two lines into one.
    if (/\s/.test(text)) return { error: 'link' };
    const link = isBareLink ? `https://${text}` : text;
    return URL.canParse(link) ? parseLink(new URL(link), language) : { error: 'link' };
  }
  return parseText(text, language);
};

/** For the clipboard: other programs read it, and so does `parseLocation`. */
export const formatCoordinates = ({ lat, lon }: Coordinates) =>
  [lat, lon].map((value) => value.toFixed(7).replace(/\.?0+$/, '')).join(', ');
