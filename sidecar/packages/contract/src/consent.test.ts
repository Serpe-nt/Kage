import { describe, expect, it } from 'vitest';

import {
  BehaviorReportSchema,
  ConsentOptionsSchema,
  ConsentOutcomeSchema,
  ConsentPlatformSchema,
  ConsentReportSchema,
  EXAMPLES,
  MAX_CONSENT_LOOK_MS,
  MAX_CONSENT_PLATFORMS,
  MAX_CONSENT_SELECTORS,
  NavigateRequestSchema,
} from './index.js';

const platform = {
  id: 'onetrust',
  marker: ['#onetrust-consent-sdk'],
  dialog: ['#onetrust-banner-sdk'],
  reject: ['#onetrust-reject-all-handler'],
  accept: ['#onetrust-accept-btn-handler'],
};

describe('the answer to a consent dialog (1.10.0, F89)', () => {
  it('takes the recognisers of a policy and the answer it asks for', () => {
    const options = {
      answer: 'reject',
      platforms: [platform, { ...platform, id: 'usercentrics', shadow_host: '#usercentrics-root' }],
      text: { container: ['cookie'], reject: ['alle ablehnen'], accept: ['alle akzeptieren'] },
      look_ms: 2500,
    };
    expect(ConsentOptionsSchema.parse(options)).toEqual(options);
    // Everything but the answer and the platforms may be left out.
    expect(ConsentOptionsSchema.safeParse({ answer: 'accept', platforms: [] }).success).toBe(true);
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
      ConsentOptionsSchema.safeParse({ answer: 'reject', platforms: [], ...change }).success;
    expect(options({ answer: 'leave' })).toBe(false);
    expect(options({ look_ms: MAX_CONSENT_LOOK_MS + 1 })).toBe(false);
    expect(options({ look_ms: -1 })).toBe(false);
    expect(
      options({ platforms: Array.from({ length: MAX_CONSENT_PLATFORMS + 1 }, () => platform) }),
    ).toBe(false);
    expect(options({ unknown: true })).toBe(false);
  });

  it('reports what it saw and answered, and a report of before 1.10.0 is still read', () => {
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
    const unlayered = Object.fromEntries(Object.entries(report).filter(([key]) => key !== 'layer'));
    expect(ConsentReportSchema.safeParse(unlayered).success).toBe(false);
    const page = EXAMPLES['PageResult']?.[0] as Record<string, unknown>;
    const behavior = page['behavior'] as Record<string, unknown>;
    expect(BehaviorReportSchema.parse(behavior).consent).toEqual({
      outcome: 'answered',
      platform: 'onetrust',
      asked: 'reject',
      answered: 'reject',
      layer: 1,
    });
    const older = Object.fromEntries(Object.entries(behavior).filter(([key]) => key !== 'consent'));
    expect(BehaviorReportSchema.parse(older).consent).toBeUndefined();
  });
});
