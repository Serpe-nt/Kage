// desk.mjs DISPLAY MODULE: what Kage's own display tells its windows, for a browser nobody drives.
import { pathToFileURL } from 'node:url';

const [display, module] = process.argv.slice(2);
const { announceDesktop, X11Connection } = await import(pathToFileURL(module).href);
const probe = await X11Connection.connect(display);
const { width, height } = probe.setup;
probe.close();
await announceDesktop(display, { x: 0, y: 32, width, height: height - 32 });
setInterval(() => {}, 1000);
