// Which tries of a lane run, and over which jobs they are spread.
//
//   BRANCH=claude/measure-qa3-<lane> node tests/qa3/plan.mjs
//
// The lane's folder is tests/qa3/<lane>. A file named RUN in it names the
// tries of this round (numbers, `#` begins a comment); without one all run.
import { appendFileSync, existsSync, readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const KINDS = [
  ['.sh', 'stack'],
  ['.rs', 'rust'],
  ['.test.ts', 'sidecar'],
];
/** Jobs of the stack at most, unless one would get longer than this. */
const JOBS = 3;
const MINUTES_OF_A_JOB = 200;

const refuse = (why) => {
  console.error(`::error::${why}`);
  process.exit(1);
};

const lane = /^claude\/measure-qa3-([a-z]+)$/.exec(process.env.BRANCH ?? '')?.[1];
if (lane === undefined) refuse('the branch is not claude/measure-qa3-<lane>, the lane in small letters');
const folder = fileURLToPath(new URL(`./${lane}/`, import.meta.url));
if (!existsSync(folder)) refuse(`there is no tests/qa3/${lane}`);

/** The value of a `# name: value` or `// name: value` among a file's first lines. */
const header = (text, name) =>
  new RegExp(`^(?:#|//) ${name}: *(.+?) *$`, 'm').exec(text.split(/\r?\n/).slice(0, 20).join('\n'))?.[1];

let tries = readdirSync(folder).flatMap((file) => {
  const number = /^(\d{3})(\..+)$/.exec(file);
  const kind = KINDS.find(([ending]) => ending === number?.[2])?.[1];
  if (kind === undefined) return [];
  const text = readFileSync(folder + file, 'utf8');
  const limit = Number(/^(\d+)m$/.exec(header(text, 'limit') ?? '15m')?.[1]);
  if (!(limit >= 1 && limit <= 60)) refuse(`${file}: "limit:" is a number of minutes from 1m to 60m`);
  const needs = (header(text, 'needs') ?? '').split(/\s+/).filter(Boolean);
  for (const need of needs) {
    if (!/^(2\.2\.1|outside|apt:[a-z0-9.+-]+|image:[a-z0-9./:_-]+@sha256:[0-9a-f]{64})$/.test(need)) refuse(`${file}: "needs: ${need}" is none of 2.2.1, outside, apt:<package>, image:<name>@sha256:<digest>`);
  }
  if (kind !== 'stack' && needs.some((need) => need === 'outside' || need === '2.2.1')) refuse(`${file}: 2.2.1 and the outside are for tries with the stack (.sh)`);
  const crate = header(text, 'crate') ?? '';
  if (kind === 'rust' && !(/^kage(-[a-z]+)?$/.test(crate) && existsSync(new URL(`../../crates/${crate}/Cargo.toml`, import.meta.url)))) refuse(`${file}: its first lines name no crate of ours ("// crate: kage-store")`);
  if (kind === 'sidecar' && !/^(contract|engine-core|engine-chromium|engine-firefox|server)$/.test(header(text, 'package') ?? '')) refuse(`${file}: its first lines name no package ("// package: engine-firefox")`);
  return [{ number: number[1], kind, limit, needs }];
});

if (existsSync(`${folder}RUN`)) {
  const wanted = readFileSync(`${folder}RUN`, 'utf8').replace(/#.*$/gm, '').split(/\s+/).filter(Boolean);
  for (const number of wanted) if (!tries.some((one) => one.number === number)) refuse(`RUN names ${number}, and there is no such try`);
  tries = tries.filter((one) => wanted.includes(one.number));
}
if (tries.length === 0) refuse(`tests/qa3/${lane} has no try to run`);
const twice = tries.find((one, index) => tries.findIndex((other) => other.number === one.number) !== index);
if (twice) refuse(`two tries have the number ${twice.number}`);

/** Spreads tries over so many jobs, the longest first, each to the job with the least so far. */
function spread(some, jobs) {
  const loads = Array.from({ length: jobs }, () => ({ tries: [], minutes: 0 }));
  // Those that need 2.2.1 or the outside stay together: getting it takes minutes.
  const old = some.filter((one) => one.needs.includes('2.2.1') || one.needs.includes('outside'));
  for (const one of old) {
    loads[0].tries.push(one);
    loads[0].minutes += one.limit;
  }
  for (const one of some.filter((other) => !old.includes(other)).sort((a, b) => b.limit - a.limit)) {
    const least = loads.reduce((a, b) => (b.minutes < a.minutes ? b : a));
    least.tries.push(one);
    least.minutes += one.limit;
  }
  return loads.filter((load) => load.tries.length > 0);
}

const include = [];
for (const [, kind] of KINDS) {
  const some = tries.filter((one) => one.kind === kind);
  if (some.length === 0) continue;
  const minutes = some.reduce((sum, one) => sum + one.limit, 0);
  const jobs = Math.max(kind === 'stack' ? JOBS : 1, Math.ceil(minutes / MINUTES_OF_A_JOB));
  spread(some, jobs).forEach((load, index) => {
    if (load.minutes > 300) refuse(`one job would get ${String(load.minutes)} minutes of tries: run fewer that need 2.2.1 or the outside at once`);
    include.push({
      name: `${kind}-${String(index + 1)}`,
      kind,
      tries: load.tries.map((one) => one.number).sort().join(' '),
      needs: [...new Set(load.tries.flatMap((one) => one.needs))].join(' '),
    });
  });
}

const out = {
  lane,
  stack: String(include.some((job) => job.kind === 'stack')),
  matrix: JSON.stringify({ include }),
  tries: tries.map((one) => one.number).sort().join(' '),
};
for (const job of include) console.log(`${job.name}: ${job.tries}${job.needs ? ` (needs ${job.needs})` : ''}`);
if (process.env.GITHUB_OUTPUT) {
  appendFileSync(process.env.GITHUB_OUTPUT, Object.entries(out).map(([key, value]) => `${key}=${value}\n`).join(''));
}
