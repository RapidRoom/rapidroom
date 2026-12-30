import { describe, expect, it } from 'vitest';
import { formatCoordinates, parseLocation } from './parseLocation';

const MUNICH = { lat: 48.137154, lon: 11.576124 };
const SYDNEY = { lat: -33.856784, lon: 151.215297 };

const PLACES: Array<[string, { lat: number; lon: number; alt?: number }, string?]> = [
  ['48.137154, 11.576124', MUNICH],
  ['48.137154,11.576124', MUNICH],
  ['  48.137154   11.576124 ', MUNICH],
  ['(48.137154, 11.576124)', MUNICH],
  ['48,137154, 11,576124', MUNICH],
  ['48,137154 11,576124', MUNICH],
  ['48,137154,11,576124', MUNICH],
  ['48,137154; 11,576124', MUNICH],
  ['48.137154° N, 11.576124° E', MUNICH],
  ['N48.137154 E11.576124', MUNICH],
  ['N48.137154E11.576124', MUNICH],
  ['11.576124 E, 48.137154 N', MUNICH],
  ['Latitude: 48.137154, Longitude: 11.576124', MUNICH],
  ['lat=48.137154 lng=11.576124', MUNICH],
  ['Longitude: 11.576124, Latitude: 48.137154', MUNICH],
  ['lng=11.576124 lat=48.137154', MUNICH],
  ['４８.１３７１５４， １１.５７６１２４', MUNICH],
  ['48.137154° N, 11.576124° O', MUNICH, 'de'],
  ['-33.856784, 151.215297', SYDNEY],
  ['−33.856784, 151.215297', SYDNEY],
  ['33.856784 S 151.215297 E', SYDNEY],
  ['48, 11', { lat: 48, lon: 11 }],
  ['0, 0', { lat: 0, lon: 0 }],
  ['90, -180', { lat: 90, lon: -180 }],

  [`48°08'13.8"N 11°34'34.0"E`, { lat: 48.1371667, lon: 11.5761111 }],
  ['48° 8′ 13.8″ N, 11° 34′ 34″ E', { lat: 48.1371667, lon: 11.5761111 }],
  ['48° 8’ 13,8” N, 11° 34’ 34” E', { lat: 48.1371667, lon: 11.5761111 }],
  [`48°8'13.8''N11°34'34''E`, { lat: 48.1371667, lon: 11.5761111 }],
  ['48 deg 8 min 13.8 sec N, 11 deg 34 min 34 sec E', { lat: 48.1371667, lon: 11.5761111 }],
  ['48:8:13.8N 11:34:34E', { lat: 48.1371667, lon: 11.5761111 }],
  ['48 8 13.8 N 11 34 34 E', { lat: 48.1371667, lon: 11.5761111 }],
  [`-33°51'24.4", 151°12'55.1"`, { lat: -33.8567778, lon: 151.2153056 }],
  [`0°30'0"S 0°15'0"W`, { lat: -0.5, lon: -0.25 }],
  [`40°25'0" N 3°42'0" O`, { lat: 40.4166667, lon: -3.7 }, 'es'],

  ["48°8.229'N 11°34.567'E", { lat: 48.13715, lon: 11.5761167 }],
  ['N 48° 08,229 E 011° 34,567', { lat: 48.13715, lon: 11.5761167 }],
  ['S 33 51.407 E 151 12.918', { lat: -33.8567833, lon: 151.2153 }],

  ['geo:48.137154,11.576124', MUNICH],
  ['geo:48.137154,11.576124,519;crs=wgs84;u=10', { ...MUNICH, alt: 519 }],
  ['geo:48.137154,11.576124?z=17', MUNICH],
  ['geo:0,0?q=48.137154,11.576124(Marienplatz)', MUNICH],

  ['https://www.google.com/maps/@48.137154,11.576124,17z?entry=ttu', MUNICH],
  // The map is moved away from the pin.
  [
    'https://www.google.com/maps/place/Sydney+Opera+House/@-33.8,151.1,12z/data=!3m1!4b1!4m6!3m5!1s0x6b12ae:0x3133!8m2!3d-33.856784!4d151.215297!16zL20',
    SYDNEY,
  ],
  ['https://www.google.de/maps/search/48.137154,+11.576124?hl=de', MUNICH],
  [
    `https://www.google.com/maps/place/48%C2%B008'13.8%22N+11%C2%B034'34.0%22E/@48.2,11.6,17z`,
    { lat: 48.1371667, lon: 11.5761111 },
  ],
  ['https://maps.google.co.uk/?q=48.137154,11.576124', MUNICH],
  ['https://www.google.com/maps?q=loc:48.137154+11.576124', MUNICH],
  ['https://www.google.com/maps/search/?api=1&query=48.137154%2C11.576124', MUNICH],
  ['https://www.google.com/maps?q=Marienplatz&ll=48.137154,11.576124', MUNICH],
  ['google.com/maps/@48.137154,11.576124,17z', MUNICH],
  ['https://www.google.com/maps/@48,11,8z', { lat: 48, lon: 11 }],

  ['https://maps.apple.com/?ll=48.137154,11.576124&q=Marienplatz', MUNICH],
  ['https://maps.apple.com/place?address=Marienplatz&coordinate=48.137154,11.576124&name=Marienplatz', MUNICH],
  ['https://maps.apple.com/?q=48.137154,11.576124&sll=1,2', MUNICH],
  // The map is moved away from the destination.
  ['https://maps.apple.com/?ll=48.2,11.6&daddr=48.137154,11.576124', MUNICH],

  ['https://www.openstreetmap.org/?mlat=48.137154&mlon=11.576124#map=15/48.2/11.6', MUNICH],
  ['https://www.openstreetmap.org/#map=17/48.137154/11.576124&layers=N', MUNICH],
  ['https://www.openstreetmap.org/node/123#map=17/48.137154/11.576124', MUNICH],
  ['https://www.openstreetmap.org/search?query=48.137154%2C11.576124', MUNICH],
];

const REFUSED: Array<[string, string]> = [
  ['https://maps.app.goo.gl/AbCdEf123', 'shortLink'],
  ['maps.app.goo.gl/AbCdEf123', 'shortLink'],
  ['https://goo.gl/maps/AbCdEf123', 'shortLink'],
  ['https://maps.apple/p/AbCdEf', 'shortLink'],
  ['https://osm.org/go/0EEQjE--', 'shortLink'],
  ['https://www.google.com/maps/place/Marienplatz', 'link'],
  ['https://www.google.com/maps/dir/Munich/Berlin/@50.3,12.4,7z', 'link'],
  ['https://www.google.com/search?q=48.137154,11.576124', 'link'],
  ['https://maps.apple.com/?q=Marienplatz', 'link'],
  ['https://example.com/48.137154,11.576124', 'link'],
  ['https://google.com.example.com/maps/@48.1,11.5,17z', 'link'],
  ['geo:0,0?q=Marienplatz', 'link'],
  ['https://', 'link'],
  // Two places: none of them is taken on a guess.
  ['https://www.google.com/maps/dir/A/B/data=!3d48.137154!4d11.576124!3d-33.856784!4d151.215297', 'link'],
  ['https://www.google.com/maps/@48.1,11.5,17z\nhttps://www.google.com/maps/@50.1,8.6,17z', 'link'],
  ['https://www.openstreetmap.org/#map=17/48.1/11.5\nhttps://www.openstreetmap.org/#map=17/50.1/8.6', 'link'],
  ['91.5, 11.5', 'range'],
  ['48.1, 180.5', 'range'],
  ['151.215297, -33.856784', 'range'],
  [`48°61'0"N 11°0'0"E`, 'range'],
  [`48°0'60"N 11°0'0"E`, 'range'],
  ['geo:91,0', 'range'],
  ['https://www.google.com/maps/@95.1,11.5,17z', 'range'],
  ['', 'unreadable'],
  ['Marienplatz 1, 80331 Munich', 'unreadable'],
  ['48.137154', 'unreadable'],
  ['48,137', 'unreadable'],
  ['48 8 13 11 34 34', 'unreadable'],
  ['48.1 N, 11.5 N', 'unreadable'],
  ['48.1, 11.5, 519', 'unreadable'],
  ['48.1 N, 11.5 O', 'unreadable'],
  ['-48.1 S, 11.5 E', 'unreadable'],
  ['2026-12-23 10:15', 'unreadable'],
  ['192.168.0.1', 'unreadable'],
  ['12/30', 'unreadable'],
  ['04/05', 'unreadable'],
];

describe('parseLocation', () => {
  it.each(PLACES)('reads %s', (text, place, language) => {
    expect(parseLocation(text, language)).toEqual(place);
  });

  it.each(REFUSED)('refuses %s: %s', (text, error) => {
    expect(parseLocation(text)).toEqual({ error });
  });

  it('refuses a long text without trying every way to split it', () => {
    const start = performance.now();
    expect(parseLocation('1 '.repeat(50_000))).toEqual({ error: 'unreadable' });
    expect(performance.now() - start).toBeLessThan(500);
  });

  it('reads what it writes', () => {
    for (const place of [MUNICH, SYDNEY, { lat: 0.0000001, lon: -0.0000002 }])
      expect(parseLocation(formatCoordinates(place))).toEqual(place);
  });
});
