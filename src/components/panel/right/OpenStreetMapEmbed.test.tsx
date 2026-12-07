// @vitest-environment jsdom
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, describe, expect, it } from 'vitest';
import tauriConf from '../../../../src-tauri/tauri.conf.json';
import OpenStreetMapEmbed from './OpenStreetMapEmbed';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let host: HTMLDivElement | null = null;

afterEach(() => {
  act(() => root?.unmount());
  host?.remove();
  root = null;
  host = null;
});

const renderIframe = (): HTMLIFrameElement => {
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  act(() => root?.render(<OpenStreetMapEmbed lat={51.5} lon={-0.1} />));
  const iframe = host.querySelector('iframe');
  if (!iframe) throw new Error('no iframe rendered');
  return iframe;
};

describe('OpenStreetMapEmbed', () => {
  it('is sandboxed to scripts only, with no same-origin, popups or navigation', () => {
    expect(renderIframe().getAttribute('sandbox')?.split(/\s+/)).toEqual(['allow-scripts']);
  });

  it('sends no referrer', () => {
    expect(renderIframe().getAttribute('referrerpolicy')).toBe('no-referrer');
  });

  it('points at the embed page the CSP frame-src allows', () => {
    const src = new URL(renderIframe().getAttribute('src') ?? '');
    expect(src.pathname).toBe('/export/embed.html');
    expect(src.searchParams.get('marker')).toBe('51.5,-0.1');
    for (const csp of [tauriConf.app.security.csp, tauriConf.app.security.devCsp]) {
      expect(csp['frame-src'].split(/\s+/)).toContain(src.origin);
    }
  });
});
