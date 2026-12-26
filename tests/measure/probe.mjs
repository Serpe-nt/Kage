// Adds to the parity suite of this checkout one test that writes down what a
// page sees and which keys it hears, for personas of several languages.
import fs from 'node:fs';

const once = (file, at, added) => {
  const text = fs.readFileSync(file, 'utf8');
  if (text.split(at).length !== 2) throw new Error(`${file}: ${at}`);
  fs.writeFileSync(file, text.replace(at, () => added + at));
};

const script = `
const hash = (text) => { let h = 0x811c9dc5; for (let i = 0; i < text.length; i += 1) h = Math.imul(h ^ text.charCodeAt(i), 0x01000193); return (h >>> 0).toString(16); };
const seen = {};
seen.languages = [navigator.language, ...navigator.languages];
seen.date = Intl.DateTimeFormat().resolvedOptions();
seen.number = Intl.NumberFormat().resolvedOptions().locale;
seen.collator = Intl.Collator().resolvedOptions().locale;
seen.sorted = ['z', 'ä', 'a', 'Z', 'å', 'ö', 'o'].sort((a, b) => a.localeCompare(b)).join('');
seen.texts = [new Date(0).toLocaleString(), new Date(0).toString(), (1234567.891).toLocaleString(), 'iI'.toLocaleUpperCase(), 'iI'.toLocaleLowerCase()];
document.body.insertAdjacentHTML('beforeend', '<form><input required id="must"><input type="email" id="mail" value="x"></form>');
seen.messages = [must.validationMessage, mail.validationMessage];
const size = (element) => { const box = element.getBoundingClientRect(); return [box.width, box.height]; };
seen.inputs = {};
for (const type of ['date', 'time', 'datetime-local', 'month', 'week', 'file', 'number', 'submit', 'reset', 'text', 'range', 'color']) {
  const input = document.createElement('input'); input.type = type; document.body.append(input); seen.inputs[type] = size(input);
}
const samples = { latin: 'Größe résumé fi 0Oo', cjk: '直骨次角海 漢字', kana: 'かなカナ', hangul: '한국어', thai: 'ภาษาไทย', arabic: 'العربية', cyrillic: 'Съешь ещё', emoji: '😀⌚☎', symbols: '→≈∑★' };
seen.fonts = {};
for (const family of ['serif', 'sans-serif', 'monospace', 'cursive', 'fantasy', 'system-ui', 'ui-sans-serif', 'Arial', 'unknown font']) {
  for (const [name, text] of Object.entries(samples)) {
    const span = document.createElement('span'); span.style.font = '32px "' + family + '"'; if (!/unknown|Arial/.test(family)) span.style.font = '32px ' + family;
    span.textContent = text; document.body.append(span);
    const canvas = document.createElement('canvas'); canvas.width = 500; canvas.height = 60;
    const context = canvas.getContext('2d'); context.font = span.style.font; context.fillText(text, 4, 40);
    seen.fonts[family + ' ' + name] = [...size(span), context.measureText(text).width, hash(canvas.toDataURL())];
    span.remove();
  }
}
for (const font of ['caption', 'icon', 'menu', 'message-box', 'small-caption', 'status-bar']) {
  const span = document.createElement('span'); span.style.font = font; document.body.append(span);
  const style = getComputedStyle(span); seen['font ' + font] = [style.fontFamily, style.fontSize, style.fontWeight];
}
navigator.keyboard.getLayoutMap().then((map) => { seen.keyboard = Object.fromEntries([...map].sort()); }, (error) => { seen.keyboard = String(error); }).then(() => {
  const out = document.createElement('pre'); out.id = 'seen'; out.textContent = encodeURIComponent(JSON.stringify(seen)); document.body.append(out);
});
`;
once(
  'tests/fixtures/site/server.mjs',
  "  // Files with names (F546)",
  `  '/zz/locale': (_req, res) => send(res, 200, 'text/html; charset=utf-8', ${JSON.stringify(
    `<!doctype html><html><head><title>Seen</title></head><body><script>${script}</script></body></html>`,
  )}),\n`,
);
once(
  'sidecar/packages/engine-core/src/testing/parity.ts',
  "    it('names a file as the site does, in any letters, and one without a name by its address (F546)'",
  `    everyIt('zz-locale', async () => {
      const out: Record<string, unknown> = {};
      for (const [locale, languages] of [
        ['de-DE', ['de-DE', 'de', 'en-US', 'en']], ['en-US', ['en-US', 'en']], ['fr-CA', ['fr-CA', 'fr', 'en']],
        ['ja-JP', ['ja-JP', 'ja', 'en-US', 'en']], ['ko-KR', ['ko-KR', 'ko', 'en-US', 'en']], ['zh-TW', ['zh-TW', 'zh', 'en-US', 'en']],
        ['th-TH', ['th-TH', 'th', 'en-US', 'en']], ['ru-RU', ['ru-RU', 'ru', 'en-US', 'en']], ['tr-TR', ['tr-TR', 'tr', 'en-US', 'en']],
      ] as [string, string[]][]) {
        const made = (await engine.generatePersona({ seed: SEEDS.first, claimed_os: subject.claimedOs, languages, generator: GENERATOR[subject.name], screen: SCREEN })).fingerprint as FingerprintDocument;
        await withContext('zz-' + locale, async (context) => {
          const page = await go(context, secure('/zz/locale'), { wait: { until: 'load', selector: '#seen' }, capture: DOM });
          const seen = JSON.parse(decodeURIComponent(/<pre id="seen">([^<]*)/.exec(page.dom_html ?? '')?.[1] ?? 'null'));
          const run = await flow(context, { behavior: { seed: SEEDS.first, typos: false }, timeout_ms: 90_000, actions: [
            { action: 'goto', url: named('/input/') }, { action: 'wait_for', selector: 'body[data-ready]' }, { action: 'click', selector: '#field' },
            { action: 'type', selector: '#field', text: 'Ab 1é ñ, ô!', timeout_ms: 60_000 }, { action: 'wait_for', ms: 300 }, { action: 'extract', capture: DOM } ] });
          const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
          out[locale] = { seen, headers: page.headers === undefined ? null : headerOf((await site.requests()).find((r) => r.path === '/zz/locale'), 'accept-language'),
            field: report.field, heard: report.events.filter((e) => /^(key|composition|beforeinput|input$)/.test(e.type)).map((e) => [e.type, e.key, e.code, e.key_code, e.composing, (e as any).input_type, (e as any).data].join(' ')) };
        }, { document: made, change: { locale, languages } });
      }
      appendFileSync(process.env['KAGE_LOCALE_OUT']!, JSON.stringify(out, null, 1));
      expect(Object.keys(out)).toHaveLength(9);
    }, 900_000);

`,
);
