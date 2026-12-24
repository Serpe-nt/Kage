import { KEY_COUNTS, PLACE, SHOWS, STATE, type KeyJudge } from '@kage/engine-core';

/** Chrome told of a tab or a window up to some 80 ms after the key it took (measured, F357). */
export const TOLD_WITHIN_MS = 250;

/**
 * What came of the keys sent. The browser gives a page a key in two parts,
 * its `keydown` and then its letter with the `keypress`, and either can be
 * lost. Only numbers and yes or no leave the page: a text can be a secret.
 */
export const judgeOf: KeyJudge = (turn, keys, sure) => `((
  turn,
  keys,
  sure,
) => {
  const begun = window.${KEY_COUNTS};
  if (begun === undefined || begun.turn !== turn || begun.win.document !== begun.document) {
    return { is: 'gone' };
  }
  const counts = begun.win.performance.eventCounts;
  let count = counts.get('keydown') - begun.downs;
  const presses = counts.get('keypress') - begun.presses;
  if (count > keys.length) {
    return { is: 'unknown' };
  }
  // The letters the first \`heard\` keys give, \`written\` those not taken back since:
  // \`nth\` is the key's place, \`accent\` whether it is one with the accent before it,
  // for which no \`keypress\` comes.
  const lettersOf = (heard) => {
    const given = [];
    const written = [];
    let accent = false;
    for (const [nth, key] of keys.slice(0, heard).entries()) {
      if (key === 'Dead') {
        accent = true;
      } else if (key === 'Backspace') {
        written.pop();
        accent = false;
      } else if (key === null || key === 'Enter' || Array.from(key).length === 1) {
        const letter = { nth, key, accent };
        given.push(letter);
        written.push(letter);
        accent = false;
      }
    }
    return { given, written, plain: given.filter((letter) => !letter.accent).length };
  };
  const shows = ${SHOWS};
  const { win, at } = ${PLACE}();
  const now = ${STATE}(win, at);
  const { was } = begun;
  const from = was?.from ?? was?.text.length ?? 0;
  const head = was?.text.slice(0, from) ?? '';
  const tail = was?.text.slice(was.to ?? from) ?? '';

  // Whether the next letter would follow \`written\`: they are in the field in their
  // order, with what the page puts between them, nothing is selected, and what was
  // behind them is behind them still. The next letter itself is not there yet.
  const follows = (written, next) => {
    if (now === null || now.from === null || now.from !== now.to) {
      return false;
    }
    const before = now.text.slice(0, now.from);
    if (!before.startsWith(head) || now.text.slice(now.from) !== tail) {
      return false;
    }
    const letters = written.filter((letter) => letter.key !== 'Enter');
    let found = 0;
    let rest = [];
    for (const sign of before.slice(head.length)) {
      if (found < letters.length && shows(letters[found], sign)) {
        found += 1;
        rest = [];
      } else {
        rest.push(sign);
      }
    }
    return found === letters.length && !rest.includes(next);
  };

  // Now and then a letter goes in though the page heard no \`keydown\` of it: its key
  // was given, and is not to be pressed again.
  if (count < keys.length && presses > lettersOf(count).plain) {
    const more = lettersOf(count + 1);
    if (presses !== more.plain || !follows(more.written, keys[count + 1])) {
      return { is: 'unknown' };
    }
    count += 1;
    begun.downs -= 1;
  }
  const { given, written, plain } = lettersOf(count);

  // Whether a letter of a key the page heard may not have gone in. Only one sent
  // about as something began to open can be missing.
  const doubted = () => {
    const late = given.filter(({ nth, key }) => nth >= sure && key !== 'Enter');
    if (late.length === 0) {
      return false;
    }
    if (
      late.every((letter) => !letter.accent) &&
      presses === plain
    ) {
      return false;
    }
    // Where no letter goes in, the key is all there is to it.
    if (now === null && ['body', 'html', 'a', 'button', undefined].includes(at?.localName)) {
      return false;
    }
    // Two letters heard and none come: the page takes its keys for itself. Of
    // the keys lost, one at most was heard at all.
    if (presses === 0 && given.filter(({ key }) => key !== 'Enter').length > 1 && late.every((letter) => !letter.accent)) {
      return false;
    }
    if (now === null) {
      return true;
    }
    // A page may refuse some letters: those in question have to be there.
    const times = (text, letter) => Array.from(text).filter((sign) => shows(letter, sign)).length;
    return late.some((letter) => {
      const same = written.filter((one) => one.key === letter.key && one.accent === letter.accent);
      return times(now.text, letter) - times(head + tail, letter) < Math.max(1, same.length);
    });
  };

  // The page is told nothing of a tab in front of it: with every key given
  // there is nothing to go on from, and it matters not what it made of them.
  const short = count < keys.length;
  return {
    is: 'heard',
    count,
    doubt: doubted(),
    moved: short && at !== begun.field,
    changed: short && !follows(written, keys[count]),
  };
})(${JSON.stringify(turn)}, ${JSON.stringify(keys)}, ${JSON.stringify(sure)})`;
