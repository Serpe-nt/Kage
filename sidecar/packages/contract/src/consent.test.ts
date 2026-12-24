import { describe, expect, it } from 'vitest';

import {
  BehaviorReportSchema,
  ConsentOptionsSchema,
  ConsentOutcomeSchema,
  ConsentPlatformSchema,
  ConsentReportSchema,
  ConsentTextSchema,
  EXAMPLES,
  MAX_CONSENT_LOOK_MS,
  MAX_CONSENT_PLATFORMS,
  MAX_CONSENT_SELECTORS,
  MAX_CONSENT_SITES,
  NavigateRequestSchema,
} from './index.js';

const platform = {
  id: 'onetrust',
  marker: ['#onetrust-consent-sdk'],
  shadow_host: null,
  dialog: ['#onetrust-banner-sdk'],
  reject: ['#onetrust-reject-all-handler'],
  accept: ['#onetrust-accept-btn-handler'],
  settings: [],
  panel: [],
  panel_reject: [],
  panel_save: [],
  choices: [],
};

const without = (whole: Record<string, unknown>, name: string) =>
  Object.fromEntries(Object.entries(whole).filter(([field]) => field !== name));

describe('the answer to a consent dialog (F89)', () => {
  it('takes the recognisers of a policy and the answer it asks for', () => {
    const options = {
      answer: 'reject',
      sites: [
        { domain: 'shop.example', answer: 'accept' },
        { domain: '[2001:db8::1]', answer: 'leave' },
      ],
      platforms: [platform, { ...platform, id: 'usercentrics', shadow_host: '#usercentrics-root' }],
      text: {
        container: ['cookie'],
        reject: ['alle ablehnen'],
        accept: ['alle akzeptieren'],
        settings: [],
        panel_reject: [],
        save: [],
      },
      look_ms: 2500,
    };
    expect(ConsentOptionsSchema.parse(options)).toEqual(options);
    // Only the look has a default; what a platform or the text lacks is said to be empty.
    expect(ConsentOptionsSchema.safeParse(without(options, 'look_ms')).success).toBe(true);
    for (const field of ['answer', 'sites', 'platforms', 'text']) {
      expect(ConsentOptionsSchema.safeParse(without(options, field)).success, field).toBe(false);
    }
    for (const field of Object.keys(platform)) {
      expect(ConsentPlatformSchema.safeParse(without(platform, field)).success, field).toBe(false);
    }
    for (const field of Object.keys(options.text)) {
      expect(ConsentTextSchema.safeParse(without(options.text, field)).success, field).toBe(false);
    }
    // The navigation example of the document asks for one.
    const asked = (EXAMPLES['NavigateRequest'] ?? []).map(
      (example) => NavigateRequestSchema.parse(example).behavior?.consent,
    );
    expect(asked.filter((consent) => consent !== undefined)).toHaveLength(1);
  });

  it('refuses what is not a recogniser it could use', () => {
    const takes = (change: Record<string, unknown>) =>
      ConsentPlatformSchema.safeParse({ ...platform, ...change }).success;
    // A platform without a dialog to look for recognises nothing.
    expect(takes({ dialog: [] })).toBe(false);
    expect(takes({ dialog: [''] })).toBe(false);
    // Names the result reports: lower case, short, no spaces.
    for (const id of ['OneTrust', 'one trust', '', '-x', 'x'.repeat(41)]) {
      expect(takes({ id }), id).toBe(false);
    }
    expect(takes({ id: 'cookie-yes_2' })).toBe(true);
    expect(takes({ reject: Array.from({ length: MAX_CONSENT_SELECTORS + 1 }, () => '#a') })).toBe(
      false,
    );
    // A platform that hides its refusal names none, and may name its settings layer.
    expect(takes({ reject: [] })).toBe(true);
    const layer = {
      settings: ['#s'],
      panel: ['#p'],
      panel_reject: ['#r'],
      panel_save: ['#v'],
      choices: ['#p input'],
    };
    expect(takes(layer)).toBe(true);
    for (const field of Object.keys(layer)) {
      expect(takes({ [field]: [''] }), field).toBe(false);
      expect(
        takes({ [field]: Array.from({ length: MAX_CONSENT_SELECTORS + 1 }, () => '#a') }),
        field,
      ).toBe(false);
    }
    const options = (change: Record<string, unknown>) =>
      ConsentOptionsSchema.safeParse({
        answer: 'reject',
        sites: [],
        platforms: [],
        text: null,
        ...change,
      }).success;
    expect(options({})).toBe(true);
    // Where nothing is answered, one site may still be, and the other way round.
    expect(options({ answer: 'leave' })).toBe(true);
    expect(options({ answer: 'maybe' })).toBe(false);
    const site = { domain: 'shop.example', answer: 'leave' };
    expect(options({ sites: [site] })).toBe(true);
    expect(options({ sites: [{ ...site, domain: '' }] })).toBe(false);
    expect(options({ sites: [{ ...site, answer: 'maybe' }] })).toBe(false);
    expect(options({ sites: Array.from({ length: MAX_CONSENT_SITES + 1 }, () => site) })).toBe(
      false,
    );
    expect(options({ look_ms: MAX_CONSENT_LOOK_MS + 1 })).toBe(false);
    expect(options({ look_ms: -1 })).toBe(false);
    expect(
      options({ platforms: Array.from({ length: MAX_CONSENT_PLATFORMS + 1 }, () => platform) }),
    ).toBe(false);
    expect(options({ unknown: true })).toBe(false);
  });

  it('reports what it saw and answered', () => {
    expect(ConsentOutcomeSchema.options).toEqual([
      'not_seen',
      'answered',
      'no_control',
      'not_on_control',
      'still_shown',
    ]);
    const report = {
      outcome: 'answered',
      platform: 'didomi',
      asked: 'reject',
      answered: 'reject',
      layer: 2,
    };
    expect(ConsentReportSchema.parse(report)).toEqual(report);
    expect(
      ConsentReportSchema.safeParse({
        outcome: 'not_seen',
        platform: null,
        asked: 'accept',
        answered: null,
        layer: null,
      }).success,
    ).toBe(true);
    // The layer is said, and there are two.
    expect(ConsentReportSchema.safeParse({ ...report, layer: 3 }).success).toBe(false);
    expect(ConsentReportSchema.safeParse(without(report, 'layer')).success).toBe(false);
    const page = EXAMPLES['PageResult']?.[0] as Record<string, unknown>;
    const behavior = page['behavior'] as Record<string, unknown>;
    expect(BehaviorReportSchema.parse(behavior).consent).toEqual({
      outcome: 'answered',
      platform: 'onetrust',
      asked: 'reject',
      answered: 'reject',
      layer: 1,
    });
    expect(BehaviorReportSchema.parse({ ...behavior, consent: null }).consent).toBeNull();
  });
});
