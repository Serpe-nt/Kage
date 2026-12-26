// compare.mjs A B: every value of two records that is not the same.
import fs from 'node:fs';
const [a, b] = process.argv.slice(2).map((file) => JSON.parse(fs.readFileSync(file, 'utf8')));
let differ = 0, all = 0;
const walk = (at, x, y) => {
  if (at.endsWith('/heard')) {
    // The order of a key's release and the next press is the hand's: only what was heard is compared.
    [x, y] = [x, y].map((heard) => heard.filter((line) => !line.startsWith('keyup')).concat(heard.filter((line) => line.startsWith('keyup')).sort()));
  }
  if (x !== null && y !== null && typeof x === 'object' && typeof y === 'object') {
    for (const key of new Set([...Object.keys(x), ...Object.keys(y)])) walk(`${at}/${key}`, x[key], y[key]);
    return;
  }
  all += 1;
  if (x !== y) { differ += 1; if (differ <= 150) console.log(at, JSON.stringify(x), '->', JSON.stringify(y)); }
};
walk('', a, b);
console.log(`${process.argv.slice(2).join(' against ')}: ${differ} of ${all} values differ`);
