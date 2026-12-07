import { describe, expect, it } from 'vitest';
import { portableFileStem } from './portableFileName';

describe('portableFileStem', () => {
  it('prefixes reserved device names with any extension and case', () => {
    expect(portableFileStem('CON')).toBe('_CON');
    expect(portableFileStem('nul.edited')).toBe('_nul.edited');
    expect(portableFileStem('Com1')).toBe('_Com1');
    expect(portableFileStem('lpt9. ')).toBe('_lpt9');
    expect(portableFileStem('console')).toBe('console');
    expect(portableFileStem('COM10')).toBe('COM10');
  });

  it('replaces invalid characters and trims dots and spaces', () => {
    expect(portableFileStem('a<b>:c"d/e\\f|g?h*i\u0007j')).toBe('a_b__c_d_e_f_g_h_i_j');
    expect(portableFileStem(' ..name.. ')).toBe('name');
    expect(portableFileStem('...')).toBe('');
  });

  it('caps the name at 200 bytes without splitting a character', () => {
    const name = portableFileStem('写'.repeat(200));
    expect(new TextEncoder().encode(name).length).toBeLessThanOrEqual(200);
    expect([...name].length).toBe(66);
  });
});
