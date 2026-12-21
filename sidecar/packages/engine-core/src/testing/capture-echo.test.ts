import { describe, expect, it } from 'vitest';

import { capturedTls, isGrease } from './capture-echo.js';

describe('the TLS lists of a browser capture', () => {
  it('knows the sixteen GREASE placeholders and nothing else', () => {
    const placeholders = '0123456789abcdef'.split('').map((digit) => `${digit}a${digit}a`);
    expect(placeholders.every(isGrease)).toBe(true);
    expect(isGrease('FAFA')).toBe(true);
    for (const value of ['1301', 'c02b', '0a1a', 'abab', 'ca34', '0a0a0', '']) {
      expect(isGrease(value), value).toBe(false);
    }
  });

  it('keeps the order sent and leaves GREASE out of every list', () => {
    expect(
      capturedTls({
        ciphers: ['3a3a', '1301', '1302', 'c02b'],
        extensions: ['0000', 'dada', '0017', 'ff01', '1a1a'],
        groups: ['8a8a', '11ec', '001d'],
        signature_algorithms: ['0403', '0804'],
        key_shares: ['2a2a', '11ec', '001d'],
        alpn: ['h2', 'http/1.1'],
        extension_bodies: { '002d': '0101', ff01: '00' },
        ech: { kdf: '0001', aead: '0003', config_id: 42, enc_len: 32, payload_len: 240 },
      }),
    ).toEqual({
      ciphers: ['1301', '1302', 'c02b'],
      extensions: ['0000', '0017', 'ff01'],
      groups: ['11ec', '001d'],
      signature_algorithms: ['0403', '0804'],
      key_shares: ['11ec', '001d'],
      alpn: ['h2', 'http/1.1'],
      extension_bodies: { '002d': '0101', ff01: '00' },
      // The AEAD and the configuration id are drawn per connection.
      ech: { kdf: '0001', enc_len: 32, payload_len: 240 },
    });
  });

  it('records no encrypted_client_hello for a hello without one', () => {
    const tls = capturedTls({
      ciphers: ['1301'],
      extensions: ['0000'],
      groups: ['001d'],
      signature_algorithms: ['0403'],
      key_shares: ['001d'],
      alpn: ['h2'],
      extension_bodies: {},
      ech: null,
    });
    expect(tls).not.toHaveProperty('ech');
    expect(tls.extension_bodies).toEqual({});
  });
});
