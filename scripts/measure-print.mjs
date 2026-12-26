// Never merged. Has the printer say when its keys go out, when the page is printed and what is in its directory (F572).
//   node scripts/measure-print.mjs [press-anyway]   the p goes out though a window came before it
import { readFileSync, writeFileSync } from 'node:fs';
const change = (name, edits) => {
  const file = `sidecar/packages/engine-firefox/src/${name}`;
  let text = readFileSync(file, 'utf8');
  for (const [from, to] of edits) {
    if (text.split(from).length !== 2) throw new Error(`${name}: ${from}`);
    text = text.replace(from, () => to);
  }
  writeFileSync(file, text);
};
const anyway = process.argv[2] === 'press-anyway';
const say = (...what) => `console.log('F572', Date.now(), ${what.join(', ')});`;
change('pdf-printer.ts', [
  [
    `            if (this.page.comings() !== comings) {
              return false;`,
    `            ${say("'p'", "this.page.comings() === comings ? 'no window yet' : 'a window came before'")}
            if (${anyway ? 'false' : 'this.page.comings() !== comings'}) {
              return false;`,
  ],
  [`          if (press.over === null) {`, `          file.writing();\n          if (press.over === null) {`],
  [`              this.awaited = false;\n              return false;`, `              ${say("'taken'")}\n              this.awaited = false;\n              return false;`],
  [`window.kagePrint.printed = true;`, `window.kagePrint.printed = true; (window.kageTimes ??= []).push(['beforeprint', Date.now()]);`],
  [`window.kagePrint.key = event;`, `window.kagePrint.key = event; (window.kageTimes ??= []).push(['heard p', Date.now()]);`],
]);
change('context.ts', [
  [
    `        answer: () => this.current.evaluate<PrintAnswer>(PRINT_ANSWER),`,
    `        answer: async () => {
          const said = await this.current.evaluate<PrintAnswer>(PRINT_ANSWER);
          ${say("'page'", 'said', "await this.current.evaluate('JSON.stringify(window.kageTimes ?? [])')")}
          return said;
        },`,
  ],
]);
change('print-dir.ts', [
  [
    `    writing: () => readdirSync(directory).filter((name) => PRINT_FILE.test(name)),`,
    `    writing: () => {
      const all = readdirSync(directory).filter((name) => !name.startsWith('mozilla')).join(' ');
      if (all !== seen) {
        seen = all;
        ${say("'directory'", 'all')}
      }
      return readdirSync(directory).filter((name) => PRINT_FILE.test(name));
    },`,
  ],
  [`  const file = path.join(directory, \`keys-`, `  let seen = '';\n  const file = path.join(directory, \`keys-`],
]);
