// Never merged. Every value two runs of the probe differ in.
import { readFileSync } from 'node:fs';

const flat = (value, at = '', into = {}) => {
  if (value !== null && typeof value === 'object') for (const [k, v] of Object.entries(value)) flat(v, `${at}/${k}`, into);
  else into[at] = value;
  return into;
};
const [a, b] = process.argv.slice(2, 4).map((file) => flat(JSON.parse(readFileSync(file, 'utf8'))));
const keys = [...new Set([...Object.keys(a), ...Object.keys(b)])].filter((k) => a[k] !== b[k]);
for (const k of keys) console.log(k, JSON.stringify(a[k]), '->', JSON.stringify(b[k]));
console.log(`${process.argv[2]} against ${process.argv[3]}: ${keys.length} of ${Object.keys(a).length} values differ`);
