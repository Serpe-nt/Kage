// hooks.mjs TREE: lets the sources of a tree be run in several ways, chosen by
// KAGE_MEASURE as a context is opened, so that one build and one machine do
// all of them in turn. An earlier commit gets those that fit it.
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const tree = process.argv[2];
const is = (...ways) => `(${JSON.stringify(ways)}.includes(process.env['KAGE_MEASURE'] ?? ''))`;

/** Puts `after` in place of `before`, which is there once; says whether it is there at all. */
function change(file, before, after) {
  const place = path.join(tree, 'sidecar/packages', file);
  // Main has no file of the desktop's.
  const text = existsSync(place) ? readFileSync(place, 'utf8') : '';
  const count = text.split(before).length - 1;
  if (count !== 1) {
    console.log(`not here (${count}): ${file}: ${before.trim().split('\n')[0]}`);
    return false;
  }
  writeFileSync(place, text.replace(before, () => after));
  return true;
}

const LOG = `...(process.env['KAGE_MEASURE_LOG'] === undefined ? {} : { MOZ_LOG: 'timestamp,sync,IMEHandler:5,WidgetFocus:5,KeyboardHandler:5', MOZ_LOG_FILE: process.env['KAGE_MEASURE_LOG'] }),`;
if (
  !change(
    'engine-firefox/src/engine.ts',
    '          FONTCONFIG_PATH: paths.fontconfig,\n',
    `          FONTCONFIG_PATH: paths.fontconfig,\n          ${LOG}\n`,
  )
) {
  process.exit(1);
}
// The focus once more, a while after the start.
change(
  'engine-firefox/src/engine.ts',
  '      await windows.activate(2000);\n',
  `      await windows.activate(2000);
      if ${is('again')} {
        const { X11Connection } = await import('@kage/engine-core');
        const connection = await X11Connection.connect(display.name);
        connection.setInputFocus(0, 'none');
        await connection.sync();
        await new Promise((resolve) => setTimeout(resolve, 300));
        connection.close();
        await windows.activate(2000);
      }
      if ${is('later')} {
        await new Promise((resolve) => setTimeout(resolve, 4000));
      }
`,
);
// Two cures. `first`: every window has the focus as it is shown, from before
// the browser starts, as under a window manager. `early`: the window the
// browser starts with has it before the first tab is opened.
change(
  'engine-firefox/src/engine.ts',
  '      browser = await firefox.launchPersistentContext(paths.userData, {\n',
  `      if ${is('first')} {
        windows = new WindowFocus(display.name, this.options.log);
        await windows.watch();
      }
      browser = await firefox.launchPersistentContext(paths.userData, {
`,
);
change(
  'engine-firefox/src/engine.ts',
  '      windows = new WindowFocus(display.name, this.options.log);\n      await windows.activate(2000);\n',
  '      windows ??= new WindowFocus(display.name, this.options.log);\n      await windows.activate(2000);\n',
);
change(
  'engine-firefox/src/engine.ts',
  '      await windows.watch();\n      const applied',
  `      if (!${is('first')}) {
        await windows.watch();
      }
      const applied`,
);
change(
  'engine-firefox/src/engine.ts',
  '      const launched = browser.pages();\n',
  `      const launched = browser.pages();
      if ${is('early')} {
        const start = new WindowFocus(display.name, this.options.log);
        await start.activate(2000);
        await new Promise((resolve) => setTimeout(resolve, 300));
      }
`,
);
// The display says nothing of a desktop.
change(
  'engine-core/src/display.ts',
  '    desktop = await announceDesktop(name, options.workArea ?? null);\n',
  `    desktop = ${is('silent', 'silent-plan')} ? { close: () => undefined } : await announceDesktop(name, options.workArea ?? null);\n`,
);
// It names nothing that it does.
change(
  'engine-core/src/x11/desktop.ts',
  '      cardinals(hints.map((name) => atom(name))),\n',
  `      cardinals(${is('nothing')} ? [] : hints.map((name) => atom(name))),\n`,
);
// It has no name.
change(
  'engine-core/src/x11/desktop.ts',
  "      Buffer.from('kage', 'utf8'),\n",
  `      Buffer.from(${is('unnamed')} ? '' : 'kage', 'utf8'),\n`,
);
// The screen's size and the paper as before F340.
change(
  'engine-firefox/src/launch-plan.ts',
  '        !FROM_THE_DISPLAY.includes(key),\n',
  `        (${is('plan', 'silent-plan')} || !FROM_THE_DISPLAY.includes(key)),\n`,
);
change(
  'engine-firefox/src/launch-plan.ts',
  '    ...paperPreferences(paper),\n',
  `    ...(${is('plan', 'silent-plan')} ? {} : paperPreferences(paper)),\n`,
);
