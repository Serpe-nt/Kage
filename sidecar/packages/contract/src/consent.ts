import { z } from 'zod';

/**
 * The answer to a site's consent dialog (spec §10.4, F89, ADR 0018): what
 * the persona clicks when a dialog asks it about cookies, and what the
 * result says it saw and answered. Kage sends the recognisers with every
 * request from `policies/consent-dialogs.yaml`, so that a change there
 * takes effect at the next page without a sidecar of its own knowing the
 * file.
 */

/** Most platforms one request recognises. */
export const MAX_CONSENT_PLATFORMS = 64;
/** Most selectors of one kind a platform names. */
export const MAX_CONSENT_SELECTORS = 8;
/** Most words or phrases of one kind the fallback by visible text names. */
export const MAX_CONSENT_PHRASES = 256;
/** Longest selector, word or phrase. */
export const MAX_CONSENT_TEXT = 300;
/** Most sites of which one request says what the persona answers there. */
export const MAX_CONSENT_SITES = 1000;
/** Longest the persona looks for a dialog a platform has yet to show; a bound, not a behavior. */
export const MAX_CONSENT_LOOK_MS = 10_000;
/** The look for a dialog where the request does not say. */
export const DEFAULT_CONSENT_LOOK_MS = 0;
/**
 * What a navigation that asks for an answer may take beyond its look, on
 * both sides' bounds (`navigation_bound` in kage-browser reads this
 * number): for each of the two layers the thinking before the hand moves
 * (at most 5 s), two ways to the control and the press; the wait for the
 * settings layer, and the looks that the dialog went away.
 */
export const CONSENT_ANSWER_ALLOWANCE_MS = 30_000;

/** What the persona answers a consent dialog. */
export const ConsentAnswerSchema = z.enum(['reject', 'accept']).meta({
  id: 'ConsentAnswer',
  description:
    'What the persona answers a consent dialog. `reject`: the control that refuses everything not essential (the default of Kage, D56). `accept`: the control that accepts everything, where the policy of the site says so.',
});
export type ConsentAnswer = z.infer<typeof ConsentAnswerSchema>;

/** What the persona does about the consent dialogs of a site: an answer, or nothing. */
export const ConsentSettingSchema = z.enum(['reject', 'accept', 'leave']).meta({
  id: 'ConsentSetting',
  description:
    'What the persona does about the consent dialogs of a site: `reject` and `accept` as `ConsentAnswer`; `leave`: it looks for none there and answers none.',
});
export type ConsentSetting = z.infer<typeof ConsentSettingSchema>;

/** What the persona does about the consent dialogs of one site. */
export const ConsentSiteSchema = z
  .strictObject({
    domain: z
      .string()
      .min(1)
      .max(253)
      .describe(
        'A host as an address shows it (lower case, an international name in its ASCII form, an IPv6 address in brackets, no trailing dot). It stands for its subdomains too, unless a nearer one is named; an IP address stands for itself.',
      ),
    answer: ConsentSettingSchema.describe('What the persona does there.'),
  })
  .meta({
    id: 'ConsentSite',
    description: 'What the persona does about the consent dialogs of one site.',
  });
export type ConsentSite = z.infer<typeof ConsentSiteSchema>;

const selectors = (description: string, least = 0) =>
  z
    .array(z.string().min(1).max(MAX_CONSENT_TEXT))
    .min(least)
    .max(MAX_CONSENT_SELECTORS)
    .describe(description);

/** How one consent platform's dialog is recognised and answered. */
export const ConsentPlatformSchema = z
  .strictObject({
    id: z
      .string()
      .regex(/^[a-z0-9][a-z0-9_-]{0,39}$/)
      .describe(
        'The name of the platform, as the result reports it: lower case letters, digits, `_` and `-`, at most 40. `text` is the fallback by visible text and no platform may take it.',
      ),
    marker: selectors(
      'CSS selectors of something that shows the platform is on the page before its dialog is (its script, its root element); attached is enough. Where one matches and no dialog shows yet, the persona looks for up to `look_ms` (by default 0: it waits for none). Empty: none.',
    ),
    shadow_host: z
      .string()
      .min(1)
      .max(MAX_CONSENT_TEXT)
      .nullable()
      .describe(
        'A CSS selector of the element whose open shadow root holds the dialog; `dialog`, `reject` and `accept` are looked for inside that root. Null: in the document.',
      ),
    dialog: selectors(
      'CSS selectors of the dialog itself. The dialog shows when one matches an element of which a person can see some part in the window; its controls are clicked only where they are in the window too, never scrolled to.',
      1,
    ),
    reject: selectors(
      'CSS selectors of the control that refuses everything not essential, on the first layer of the dialog. Empty: the platform shows none there.',
    ),
    accept: selectors('CSS selectors of the control that accepts everything.'),
    settings: selectors(
      'CSS selectors of the control on the first layer that opens the settings layer. Where the answer is `reject` and the first layer shows no refusal, the persona opens the settings with it (owner, 2026-12-21). Empty: the platform has none, and such a dialog is left.',
    ),
    panel: selectors(
      'CSS selectors of the settings layer itself, which tell the persona it opened. Empty: `panel_reject` tells it, and `panel_save` is never clicked.',
    ),
    panel_reject: selectors(
      'CSS selectors of a plain control on the settings layer that refuses everything not essential ("Reject all"). Empty: none.',
    ),
    panel_save: selectors(
      'CSS selectors of the control on the settings layer that saves the choices as they are shown ("Save", "Confirm my choices"). The persona clicks it only where no `panel_reject` shows, `panel` and `choices` are named and every choice of the layer is off, read again once the pointer rests on it; it never turns a choice itself. Empty: none.',
    ),
    choices: selectors(
      "CSS selectors of the settings layer's choices for the purposes that are not essential: checkboxes, or elements with the role `switch` or `checkbox`. A disabled one is not counted. `panel_save` is clicked only where at least one is read and every one is off (unchecked, or `aria-checked` and `aria-pressed` `false`), and so is every other choice `panel` draws. Empty: none, and `panel_save` is never clicked.",
    ),
  })
  .meta({
    id: 'ConsentPlatform',
    description:
      "How one consent platform's dialog is recognised and answered. Every selector is read in the isolated world of the top document (an open shadow root with `shadow_host`); a dialog inside a frame is not seen.",
  });
export type ConsentPlatform = z.infer<typeof ConsentPlatformSchema>;

const phrases = (description: string) =>
  z.array(z.string().min(1).max(MAX_CONSENT_TEXT)).max(MAX_CONSENT_PHRASES).describe(description);

/** The fallback by visible text, for a dialog no platform recognises. */
export const ConsentTextSchema = z
  .strictObject({
    container: phrases(
      'Words that mark a consent dialog: an element whose `id`, `class` or `aria-label` holds one of them (compared in lower case) is one, and so is a `dialog` or an element with the role `dialog` or `alertdialog` whose text says "cookie". At least one is needed for the fallback to look at all.',
    ),
    reject: phrases(
      'What the control that refuses everything not essential says, in the languages of the personas: compared with the visible text of a button (white space collapsed, lower case), equal and nothing else. One that is a single word, with no white space in it ("Decline"), does not say what it refuses: it is pressed only where the text of its dialog says "cookie" and something in the dialog says one of `accept`; else it is not pressed, the settings of its dialog stay closed, and a dialog with no other refusal is left (`no_control`, unless another dialog is answered).',
    ),
    accept: phrases('What the control that accepts everything says, compared the same way.'),
    settings: phrases(
      'What the control that opens the settings layer says, compared the same way. A dialog of the fallback is a button of `reject` or `accept` in view; one of `settings` alone is none. It is clicked only beside a button of `accept` in the same dialog, and where that dialog has none of `reject`. Empty: none.',
    ),
    panel_reject: phrases(
      'What the control of the settings layer that refuses everything not essential says, compared the same way: only words that say all of it ("Reject all"), as a bare "Reject" on that layer is often of one purpose. Empty: none.',
    ),
    save: phrases(
      "What the control that saves the settings layer's choices says, compared the same way. It is clicked only where no button of `panel_reject` shows and every checkbox and switch of the outermost consent dialog that holds it is off (a disabled one not counted, at least one read), and it holds no radio or select. Empty: none.",
    ),
  })
  .meta({
    id: 'ConsentText',
    description:
      'The fallback by visible text: a button inside an element that marks a consent dialog, whose whole text is one of the phrases, and that no other button of the same dialog says too. A link that leads elsewhere, a field and a button that submits a form are never answered.',
  });
export type ConsentText = z.infer<typeof ConsentTextSchema>;

/** What a navigation asks of the persona about a consent dialog. */
export const ConsentOptionsSchema = z
  .strictObject({
    answer: ConsentSettingSchema.describe(
      'What the persona does about the dialogs of a site that `sites` does not name.',
    ),
    sites: z
      .array(ConsentSiteSchema)
      .max(MAX_CONSENT_SITES)
      .describe(
        'The sites with a setting of their own. A dialog belongs to the site that shows it (the host of the document in the tab as the persona looks), whatever site the request asked for: after a redirect, a client redirect included, the setting is that of the site the tab came to. The nearest `domain` counts, whatever the order.',
      ),
    platforms: z
      .array(ConsentPlatformSchema)
      .max(MAX_CONSENT_PLATFORMS)
      .describe('The platforms the persona recognises, looked for in this order.'),
    text: ConsentTextSchema.nullable().describe(
      'The fallback by visible text, looked at when no platform shows a dialog; null: none.',
    ),
    look_ms: z
      .number()
      .int()
      .min(0)
      .max(MAX_CONSENT_LOOK_MS)
      .optional()
      .describe(
        "The longest the persona looks for a dialog where a platform's marker is on the page and no dialog shows yet, before its first scroll; drawn for each page between half of it and all of it from the request's seed. Default 0: no wait, and a dialog that shows later is answered between two turns of the wheel. Where no marker is on the page nothing is waited for. The time the look and the answer take comes out of the patience where the page is scrolled; a navigation's bound counts the look and 30 s for the answer on top.",
      ),
  })
  .meta({
    id: 'ConsentOptions',
    description:
      "What the persona does about a consent dialog (spec §10.4, F89): before its first scroll it looks for one, between two turns of the wheel until it has acted on one, and once after the last; one it sees is answered by a click of the persona's own hand on the control that the answer of the site names, as on any link: the pointer travels there, rests, and the button goes down only where what the pointer rests on is that control. Where that answer is `reject` and the first layer shows no refusal, the persona opens the settings layer by hand and clicks a plain refusal there, else a save with every choice shown off; it never turns a choice, and with neither it leaves the dialog (owner, 2026-12-21). Nothing is clicked by a script and nothing of the page is changed. What the site keeps of the answer (its cookie, its storage) stays in the persona's profile, so that the next visit sees no dialog.",
  });
export type ConsentOptions = z.infer<typeof ConsentOptionsSchema>;

/** How the answer to a consent dialog ended. */
export const ConsentOutcomeSchema = z
  .enum(['not_seen', 'answered', 'no_control', 'not_on_control', 'still_shown'])
  .meta({
    id: 'ConsentOutcome',
    description:
      'How the answer to a consent dialog ended. `not_seen`: no dialog showed while the persona looked. `answered`: the control was clicked and the dialog went away (or the page went on to another document). `no_control`: the dialog was left with no control for the answer asked: on the first layer (`layer` 1: none came into the window, and no settings to open; or a refusal of one word that does not say what it refuses), or on the settings layer the persona opened (`layer` 2: no plain refusal, and no save with every choice off; or the layer never showed). `not_on_control`: the hand did not come to rest on the control (something lay over it, or it went away), so it did not click. `still_shown`: the control was clicked and the dialog still showed a moment later.',
  });
export type ConsentOutcome = z.infer<typeof ConsentOutcomeSchema>;

/** What the persona saw of a consent dialog and what it answered. */
export const ConsentReportSchema = z
  .strictObject({
    outcome: ConsentOutcomeSchema.describe('How it ended.'),
    platform: z
      .string()
      .max(40)
      .nullable()
      .describe(
        'The platform whose dialog showed, by its `id`, or `text` for the fallback by visible text; null when none showed.',
      ),
    asked: ConsentAnswerSchema.describe(
      'The answer the request asked for on the site the persona looked at.',
    ),
    answered: ConsentAnswerSchema.nullable().describe(
      'The answer the persona clicked; null when it clicked none. A save of the settings layer with every choice off is `reject`.',
    ),
    layer: z
      .number()
      .int()
      .min(1)
      .max(2)
      .nullable()
      .describe(
        'The layer of the dialog the persona answered or left it on: 1 the first; 2 the settings layer it opened by hand because the first showed no refusal (one click more than the answer); null when no dialog showed.',
      ),
  })
  .meta({
    id: 'ConsentReport',
    description:
      'What the persona saw of a consent dialog during a navigation, and what it answered. It names the platform and the answer, never what the dialog said.',
  });
export type ConsentReport = z.infer<typeof ConsentReportSchema>;
