import net from 'node:net';

import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';

import { InputCovered, type KeyLevels } from '../behavior/device.js';
import { motorProfile } from '../behavior/profile.js';
import { planTyping } from '../behavior/typing.js';
import { DisplayPool, keyboardLayoutOf, startXvfb, type VirtualDisplay } from '../display.js';
import { silentLog } from '../engine.js';
import { SeededRandom } from '../seeded-random.js';
import { ownDisplays } from '../testing/displays.js';

import {
  OPCODE,
  X11Connection,
  X11Error,
  parseSetup,
  socketPathOf,
  type Geometry,
} from './connection.js';
import { announceDesktop } from './desktop.js';
import { FileWindow, InputBesideFileWindow } from './file-window.js';
import { WindowFocus, activateWindowOn, focusTopWindow, focusTopWindowOn } from './focus.js';
import { Keymap, X11Input } from './input.js';
import { KEYSYM_LEVEL3, KEYSYM_SHIFT, NAMED_KEYSYMS, keysymsOf, unicodeKeysym } from './keysyms.js';

/**
 * The X11 client against a real X server: an Xvfb with a German keyboard,
 * as a persona of a German proxy gets it.
 */

// Numbers of its own: another suite may run beside this one (F376).
const own = await ownDisplays(4);
const pool = new DisplayPool(own.isFree);
let number: number;
let display: VirtualDisplay;
let started = false;

beforeAll(async () => {
  number = pool.acquire();
  display = await startXvfb(number, { width: 1280, height: 800, depth: 24 }, { layout: 'de' });
  started = true;
  // Longer than the start and the keyboard's setup may each take, so that a
  // slow one fails with its own words.
}, 30_000);

afterAll(async () => {
  if (started) {
    await display.stop();
  }
  pool.release(number);
  await own.release();
});

describe('the connection', () => {
  it('finds the socket of a local display and refuses anything else', () => {
    expect(socketPathOf(':100')).toBe('/tmp/.X11-unix/X100');
    expect(socketPathOf(':7.0')).toBe('/tmp/.X11-unix/X7');
    expect(() => socketPathOf('host:0')).toThrow(X11Error);
    expect(() => socketPathOf('')).toThrow(/not a local display name/);
  });

  it('reads the answer to the setup: incomplete, refused, accepted', () => {
    expect(parseSetup(Buffer.alloc(4))).toBeNull();
    const refused = Buffer.alloc(16);
    refused[1] = 6;
    refused.writeUInt16LE(2, 6);
    refused.write('denied', 8, 'latin1');
    expect(parseSetup(refused.subarray(0, 12))).toBeNull();
    expect(() => parseSetup(refused)).toThrow(/refused the connection: denied/);
    const empty = Buffer.alloc(8 + 36);
    empty[0] = 1;
    empty.writeUInt16LE(9, 6);
    expect(() => parseSetup(empty)).toThrow(/described no screen/);
  });

  it('says so when there is no such display', async () => {
    const error: unknown = await X11Connection.connect(':3999').catch((thrown: unknown) => thrown);
    expect(error).toBeInstanceOf(X11Error);
    expect((error as X11Error).message).toContain('cannot connect to the X server at :3999');
    await expect(X11Input.open(':3999')).rejects.toBeInstanceOf(X11Error);
  });

  it('describes the screen, answers requests, and reports what it refuses', async () => {
    const connection = await X11Connection.connect(display.name);
    expect(connection.setup).toMatchObject({
      width: 1280,
      height: 800,
      minKeycode: 8,
      maxKeycode: 255,
    });
    expect(connection.setup.root).toBeGreaterThan(0);
    expect(await connection.queryExtension('XTEST')).toMatchObject({
      majorOpcode: expect.any(Number) as number,
    });
    expect(await connection.queryExtension('NO-SUCH-EXTENSION')).toBeNull();
    const atom = await connection.internAtom('_KAGE_TEST');
    expect(await connection.internAtom('_KAGE_TEST')).toBe(atom);
    expect(connection.newResourceId()).not.toBe(connection.newResourceId());

    // A request with a reply that the server refuses rejects with its error code (3: no such window).
    const window = Buffer.alloc(4);
    window.writeUInt32LE(0x7fff_fff0, 0);
    await expect(connection.request(OPCODE.queryPointer, 0, window)).rejects.toMatchObject({
      code: 3,
    });
    // A request without a reply shows its refusal at the next sync, once.
    connection.changeProperty(0x7fff_fff0, atom, 6, 32, Buffer.alloc(4));
    await expect(connection.sync()).rejects.toBeInstanceOf(X11Error);
    await expect(connection.sync()).resolves.toBeUndefined();

    connection.close();
    connection.close();
    expect(() => {
      connection.send(OPCODE.getInputFocus, 0);
    }).toThrow(/closed/);
    await expect(connection.sync()).rejects.toBeInstanceOf(X11Error);
  });

  it('publishes the work area of the desktop for as long as it is held', async () => {
    const hint = await announceDesktop(display.name, { x: 0, y: 32, width: 1280, height: 768 });
    const connection = await X11Connection.connect(display.name);
    const read = async (name: string) => {
      const body = Buffer.alloc(20);
      body.writeUInt32LE(connection.setup.root, 0);
      body.writeUInt32LE(await connection.internAtom(name), 4);
      body.writeUInt32LE(64, 16);
      // GetProperty (20) of any type.
      const reply = await connection.request(20, 0, body);
      const count = reply.readUInt32LE(16);
      return Array.from({ length: count }, (_unused, index) => reply.readUInt32LE(32 + index * 4));
    };
    expect(await read('_NET_WORKAREA')).toEqual([0, 32, 1280, 768]);
    expect(await read('_NET_DESKTOP_GEOMETRY')).toEqual([1280, 800]);
    expect(await read('_NET_SUPPORTING_WM_CHECK')).toHaveLength(1);
    expect(await read('_NET_SUPPORTED')).toContain(await connection.internAtom('_NET_WORKAREA'));
    hint.close();
    connection.close();
    await expect(
      announceDesktop(':3998', { x: 0, y: 0, width: 1, height: 1 }),
    ).rejects.toBeInstanceOf(X11Error);
  });
});

describe('key symbols and keymaps', () => {
  it('names the symbols a character may have', () => {
    expect(keysymsOf('a')).toEqual([0x61]);
    expect(keysymsOf('ä')).toEqual([0xe4]);
    expect(keysymsOf('€')).toEqual([0x20ac, 0x0100_20ac]);
    expect(keysymsOf('ж')).toEqual([0x0100_0436]);
    expect(keysymsOf('\n')).toEqual([0xff0d]);
    expect(keysymsOf('\t')).toEqual([0xff09]);
    expect(keysymsOf('')).toEqual([]);
    expect(unicodeKeysym('ж')).toBe(0x0100_0436);
    expect(unicodeKeysym('')).toBe(0x20);
    expect(NAMED_KEYSYMS['Enter']).toBe(0xff0d);
  });

  it('finds keys by level, prefers the plain one, and knows a spare key', () => {
    const rows = [
      [0x61, 0x41, 0, 0, 0x40, 0],
      [0x62, 0x61, 0, 0, 0, 0x20ac],
      [0, 0, 0, 0, 0, 0],
      [KEYSYM_SHIFT, 0, 0, 0, 0, 0],
    ];
    const keymap = new Keymap(rows, 10);
    expect(keymap.find(0x61)).toEqual({ keycode: 10, shift: false, altGr: false });
    expect(keymap.find(0x41)).toEqual({ keycode: 10, shift: true, altGr: false });
    expect(keymap.find(0x40)).toEqual({ keycode: 10, shift: false, altGr: true });
    expect(keymap.findCharacter('€')).toEqual({ keycode: 11, shift: true, altGr: true });
    expect(keymap.findCharacter('ж')).toBeNull();
    expect(keymap.find(KEYSYM_LEVEL3)).toBeNull();
    expect(keymap.spare).toBe(12);
    expect(new Keymap([[0x61]], 8).spare).toBeNull();
  });
});

describe('the Command key (F529)', () => {
  it('is pressed on a Mac\u2019s keyboard, and on no other', async () => {
    const mac = await X11Input.open(display.name, { commandKey: true });
    const other = await X11Input.open(display.name);
    try {
      expect(mac.levelsOf('Meta')).toMatchObject({ shift: false, altGr: false, onLayout: true });
      await mac.keyDown('Meta');
      await mac.keyUp('Meta');
      await expect(other.keyDown('Meta')).rejects.toThrow('not a key this keyboard knows');
    } finally {
      await mac.close();
      await other.close();
    }
  });
});

describe('the input of a display', () => {
  it('moves the pointer where it is told, and never off the screen', async () => {
    const input = await X11Input.open(display.name);
    expect(input.screen).toEqual({ width: 1280, height: 800 });
    await input.pointerMove(300.4, 200.6);
    await input.flush();
    expect(await input.pointerPosition()).toEqual({ x: 300, y: 201 });
    await input.pointerMove(5000, -20);
    await input.flush();
    expect(await input.pointerPosition()).toEqual({ x: 1279, y: 0 });
    for (const button of ['left', 'middle', 'right'] as const) {
      await input.buttonDown(button);
      await input.buttonUp(button);
    }
    for (const direction of ['up', 'down', 'left', 'right'] as const) {
      await input.wheelNotch(direction);
    }
    await input.flush();
    await input.close();
    await input.close();
  });

  it('knows a German keyboard: Shift for capitals, AltGr for @ and €, Z where Y is', async () => {
    const input = await X11Input.open(display.name);
    const placed = { keycode: expect.any(Number) as unknown, compose: null };
    // A letter's typo slips onto the keys next to its own (typing-04).
    expect(input.levelsOf('z')).toEqual({
      shift: false,
      altGr: false,
      onLayout: true,
      ...placed,
      neighbours: 'tghu',
    });
    expect(input.levelsOf('Z')).toEqual({
      shift: true,
      altGr: false,
      onLayout: true,
      ...placed,
      neighbours: 'TGHU',
    });
    expect(input.levelsOf('ü')).toEqual({ shift: false, altGr: false, onLayout: true, ...placed });
    expect(input.levelsOf('@')).toEqual({ shift: false, altGr: true, onLayout: true, ...placed });
    expect(input.levelsOf('€')).toEqual({ shift: false, altGr: true, onLayout: true, ...placed });
    expect(input.levelsOf('Enter')).toEqual({
      shift: false,
      altGr: false,
      onLayout: true,
      ...placed,
    });
    expect(input.levelsOf('ж')).toEqual({ shift: false, altGr: false, onLayout: false, ...placed });
    expect(() => input.levelsOf('NoSuchKey')).toThrow(/not a key this keyboard knows/);
    // The key a character is on, on any of its levels (browser-06): Z
    // where Y is, `%` on 5, `/` on 7, `@` on Q and `€` on E with AltGr.
    const keyOf = (key: string) => input.levelsOf(key).keycode;
    for (const [plain, other] of [
      ['z', 'Z'],
      ['5', '%'],
      ['7', '/'],
      ['1', '!'],
      ['q', '@'],
      ['e', '€'],
      ['ж', 'ю'],
    ] as const) {
      expect(keyOf(other), `${plain} ${other}`).toBe(keyOf(plain));
    }
    expect(new Set(['y', 'z', '5', '6', 'q', 'e', ' ', 'Enter', 'ж'].map(keyOf)).size).toBe(9);
    // Every kind of key goes down and up without the server refusing anything.
    for (const key of ['Shift', 'AltGraph', 'a', 'Enter', 'Backspace', ' ']) {
      await input.keyDown(key);
      await input.keyUp(key);
    }
    await input.flush();
    await input.reloadKeymap();
    expect(input.levelsOf('y').onLayout).toBe(true);
    await input.close();
  });

  it('presses no key once something is in front, also after it waited for its keyboard (F282)', async () => {
    const input = await X11Input.open(display.name);
    try {
      for (const key of ['Shift', 'a', 'ж']) {
        await expect(input.keyDown(key, () => true)).rejects.toBeInstanceOf(InputCovered);
      }
      // In front only at one of its looks, the last one as the character has a key lent: it
      // is gone again by the time that key was given back.
      const { down } = input as unknown as { down: Map<string, number> };
      let looks = 0;
      await input.keyDown('ж', () => {
        looks += 1;
        return false;
      });
      await input.keyUp('ж');
      expect(looks).toBeGreaterThan(1);
      for (let at = 1; at <= looks; at += 1) {
        let asked = 0;
        const covered = () => (asked += 1) === at;
        await expect(input.keyDown('ж', covered)).rejects.toBeInstanceOf(InputCovered);
        expect([...down]).toEqual([]);
      }
      await input.keyDown('ж', () => false);
      expect([...down.keys()]).toEqual(['ж']);
      await input.keyUp('ж');
      await input.flush();
    } finally {
      await input.close();
    }
  });

  it('lends a spare key to a character the layout does not have, and takes it back', async () => {
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const free = async () =>
      (await connection.keyboardMapping()).filter((row) => row.every((keysym) => keysym === 0))
        .length;
    const before = await free();
    await input.keyDown('ж');
    expect(await free()).toBe(before - 1);
    // A second such character takes the same key over.
    await input.keyDown('ю');
    expect(await free()).toBe(before - 1);
    await input.keyUp('ю');
    await input.keyUp('ж');
    expect(await free()).toBe(before);
    await input.flush();
    connection.close();
    await input.close();
  });

  it('lends twelve keys before typing, and types a character with none of its own yet on the key lent at the press (browser-07)', async () => {
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const free = async () =>
      (await connection.keyboardMapping()).filter((row) => row.every((keysym) => keysym === 0))
        .length;
    const before = await free();
    const letters = Array.from('абвгдежзийклмнопрст');
    const lending = await input.prepare(letters.join(''));
    // The German keymap has twelve spare keys a page hears with no `code`.
    expect(await free()).toBe(before - 12);
    const keycodes = letters.map((letter) => input.levelsOf(letter).keycode);
    expect(new Set(keycodes.slice(0, 12)).size).toBe(12);
    // The rest share the one key lent at the press, the way it was before.
    const rest = new Set(keycodes.slice(12));
    expect(rest.size).toBe(1);
    expect(keycodes.slice(0, 12)).not.toContain([...rest][0]);
    await input.keyDown('р');
    expect(await free()).toBe(before - 13);
    await input.keyUp('р');
    await input.keyDown('а');
    await input.keyUp('а');
    expect(await free()).toBe(before - 12);
    await input.unprepare(lending);
    expect(await free()).toBe(before);
    await input.flush();
    connection.close();
    await input.close();
  });

  it('lends the keys again while a text is typed: each character it lacks has a key of its own when pressed (F229)', async () => {
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const { minKeycode } = connection.setup;
    const free = async () =>
      (await connection.keyboardMapping()).filter((row) => row.every((keysym) => keysym === 0))
        .length;
    const before = await free();
    // Twenty-five letters the German layout lacks, typed at a hand's pace.
    const text = 'абвгд ежзийкл мнопр стуфх цчш абв мнс тух ца';
    const lending = await input.prepare(text);
    let fewest = before;
    let slowest = 0;
    for (const character of text) {
      // A press takes no time: nothing is lent at the press (that took 60 ms and more).
      const pressed = performance.now();
      await input.keyDown(character);
      slowest = Math.max(slowest, performance.now() - pressed);
      await input.flush();
      if (character !== ' ') {
        // The key it went down on carries it, and the one spare key is not lent.
        const keycode = input.levelsOf(character).keycode ?? 0;
        const row = (await connection.keyboardMapping())[keycode - minKeycode];
        expect(row?.[0]).toBe(unicodeKeysym(character));
        fewest = Math.min(fewest, await free());
      }
      await new Promise((resolve) => setTimeout(resolve, 80));
      await input.keyUp(character);
      await new Promise((resolve) => setTimeout(resolve, 70));
    }
    expect(fewest).toBe(before - 12);
    expect(slowest).toBeLessThan(30);
    await input.unprepare(lending);
    expect(await free()).toBe(before);
    await input.flush();
    connection.close();
    await input.close();
  }, 30_000);

  it('lends again only the keys its own text was lent, and gives back what they carry, also half way through a lending again (F229)', async () => {
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const { minKeycode } = connection.setup;
    const free = async () =>
      (await connection.keyboardMapping()).filter((row) => row.every((keysym) => keysym === 0))
        .length;
    const carries = async (character: string) => {
      const keycode = input.levelsOf(character).keycode ?? 0;
      return (await connection.keyboardMapping())[keycode - minKeycode]?.[0];
    };
    const before = await free();
    // Another typing holds `ю`, which this text does not have: its key is
    // not this text's to lend again.
    const other = await input.prepare('ю');
    const yu = input.levelsOf('ю').keycode;
    const text = 'абвгдежзийклмнопр';
    const lending = await input.prepare(text);
    expect(await free()).toBe(before - 12);
    for (const character of text) {
      await input.keyDown(character);
      expect(await carries(character)).toBe(unicodeKeysym(character));
      await input.keyUp(character);
      await new Promise((resolve) => setTimeout(resolve, 70));
    }
    expect(input.levelsOf('ю').keycode).toBe(yu);
    expect(await carries('ю')).toBe(unicodeKeysym('ю'));
    await input.unprepare(lending);
    expect(await free()).toBe(before - 1);
    // A lending again held half way: giving back waits for it, then
    // takes back every key, what it was lending included.
    const remap = input as unknown as {
      remap(changes: ReadonlyMap<number, readonly number[]>): Promise<void>;
    };
    const original = remap.remap.bind(input);
    let go: () => void = () => undefined;
    const held = new Promise<void>((resolve) => {
      go = resolve;
    });
    const again = await input.prepare(text);
    const spy = vi.spyOn(remap, 'remap').mockImplementationOnce(async (changes) => {
      await held;
      return original(changes);
    });
    await input.keyDown('а');
    await input.keyUp('а');
    await new Promise((resolve) => setTimeout(resolve, 150));
    expect(spy).toHaveBeenCalledTimes(1);
    let given = false;
    const giving = input.unprepare(again).then(() => {
      given = true;
    });
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(given).toBe(false);
    go();
    await giving;
    spy.mockRestore();
    expect(await free()).toBe(before - 1);
    await input.unprepare(other);
    expect(await free()).toBe(before);
    await input.flush();
    connection.close();
    await input.close();
  }, 30_000);

  it('moves a text on only by a press of a letter it needs next: a key pressed apart from it moves nothing (the review of F229)', async () => {
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const free = async () =>
      (await connection.keyboardMapping()).filter((row) => row.every((keysym) => keysym === 0))
        .length;
    const before = await free();
    const text = 'абвгдежзийклмн';
    const lending = await input.prepare(text);
    // `н` is the text's last letter: pressed apart from it (another
    // typing's key, a lone press), it took the text past all the others,
    // and `м` and `н` were never lent a key again.
    await input.keyDown('н');
    await input.keyUp('н');
    let fewest = before;
    for (const character of text) {
      await input.keyDown(character);
      fewest = Math.min(fewest, await free());
      await input.keyUp(character);
      await new Promise((resolve) => setTimeout(resolve, 70));
    }
    expect(fewest).toBe(before - 12);
    await input.unprepare(lending);
    expect(await free()).toBe(before);
    await input.flush();
    connection.close();
    await input.close();
  }, 30_000);

  it('fails the press of a character whose key the display refused to lend again, and gives every key back (F229)', async () => {
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const free = async () =>
      (await connection.keyboardMapping()).filter((row) => row.every((keysym) => keysym === 0))
        .length;
    const before = await free();
    const lending = await input.prepare('абвгдежзийклм');
    const remap = vi
      .spyOn(input as unknown as { remap(changes: unknown): Promise<void> }, 'remap')
      .mockRejectedValueOnce(new X11Error('the display refused the mapping'));
    // `а` comes up; its key goes to `м` once applications read the release.
    await input.keyDown('а');
    await input.keyUp('а');
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(remap).toHaveBeenCalledTimes(1);
    await expect(input.keyDown('м')).rejects.toThrow(/refused the mapping/);
    remap.mockRestore();
    await input.unprepare(lending);
    expect(await free()).toBe(before);
    await input.flush();
    connection.close();
    await input.close();
  });

  it('lets a key up on the key code it went down on, and nothing lent stays down', async () => {
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    // QueryKeymap (44): one bit for every key code that is down now.
    const isDown = async (keycode: number | null) => {
      const ask = connection as unknown as {
        request(opcode: number, data: number): Promise<Buffer>;
      };
      const reply = await ask.request(44, 0);
      const code = keycode ?? 0;
      return ((reply[8 + Math.floor(code / 8)] ?? 0) & (1 << (code % 8))) !== 0;
    };
    const lending = await input.prepare('ж');
    const zhe = input.levelsOf('ж').keycode;
    await input.keyDown('ж');
    await input.flush();
    expect(await isDown(zhe)).toBe(true);
    // The keys lent for the text are given back with ж still down (a typing
    // that was stopped): it comes up first, on its own key code.
    await input.unprepare(lending);
    expect(await isDown(zhe)).toBe(false);
    // A later release finds nothing to let up and sends nothing wrong.
    await input.keyUp('ж');
    await input.keyDown('a');
    await input.flush();
    const a = input.levelsOf('a').keycode;
    expect(await isDown(a)).toBe(true);
    await input.keyUp('a');
    await input.flush();
    expect(await isDown(a)).toBe(false);
    connection.close();
    await input.close();
  });

  it('gives back only what one lending lent: two typings that overlap keep their keys', async () => {
    // A typing stopped late and a retry, on one display.
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const free = async () =>
      (await connection.keyboardMapping()).filter((row) => row.every((keysym) => keysym === 0))
        .length;
    const before = await free();
    const old = await input.prepare('жю');
    const retry = await input.prepare('жя');
    expect(await free()).toBe(before - 3);
    const zhe = input.levelsOf('ж').keycode;
    await input.keyDown('ж');
    // The old typing gives back: `ю` goes, `ж` stays lent and stays down.
    await input.unprepare(old);
    expect(await free()).toBe(before - 2);
    expect(input.levelsOf('ж').keycode).toBe(zhe);
    expect(input.levelsOf('ю').onLayout).toBe(false);
    expect(input.levelsOf('я').keycode).not.toBe(input.levelsOf('ю').keycode);
    await input.keyUp('ж');
    await input.unprepare(retry);
    expect(await free()).toBe(before);
    // Giving back twice does nothing more.
    await input.unprepare(retry);
    expect(await free()).toBe(before);
    await input.flush();
    connection.close();
    await input.close();
  });

  it('makes a letter the layout lacks with its dead key: é is ´ then e (browser-07)', async () => {
    const input = await X11Input.open(display.name);
    expect(input.levelsOf('é').compose).toEqual({ dead: 'Dead:acute', base: 'e' });
    expect(input.levelsOf('É').compose).toEqual({ dead: 'Dead:acute', base: 'E' });
    expect(input.levelsOf('è').compose).toEqual({ dead: 'Dead:grave', base: 'e' });
    expect(input.levelsOf('û').compose).toEqual({ dead: 'Dead:circumflex', base: 'u' });
    expect(input.levelsOf('é')).toMatchObject({ onLayout: true, keycode: null });
    // A letter on the layout is typed as itself, a character no dead key
    // makes is lent a key, and a dead key is a key like any other.
    expect(input.levelsOf('ü').compose).toBeNull();
    expect(input.levelsOf('ж').compose).toBeNull();
    expect(input.levelsOf('Dead:acute')).toMatchObject({ onLayout: true, compose: null });
    expect(input.levelsOf('Dead:grave')).toMatchObject({ shift: true, onLayout: true });
    for (const key of ['Dead:acute', 'e', 'Dead:grave', 'a']) {
      await input.keyDown(key);
      await input.keyUp(key);
    }
    await input.flush();
    await input.close();
    // For a browser that does not compose them, `é` is lent a key.
    const plain = await X11Input.open(display.name, { deadKeys: false });
    expect(plain.levelsOf('é')).toMatchObject({ onLayout: false, compose: null });
    expect(plain.levelsOf('ü')).toMatchObject({ onLayout: true, compose: null });
    await plain.close();
  });

  it('lends each such character a key of its own before typing, and takes them back (browser-07)', async () => {
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const free = async () =>
      (await connection.keyboardMapping()).filter((row) => row.every((keysym) => keysym === 0))
        .length;
    const before = await free();
    // `é` has a dead key, `ж` and `ю` none: two keys are lent, once.
    const lending = await input.prepare('жюжé a');
    expect(lending.characters).toEqual(['ж', 'ю']);
    expect(await free()).toBe(before - 2);
    const zhe = input.levelsOf('ж');
    const yu = input.levelsOf('ю');
    expect(zhe.onLayout).toBe(false);
    expect(zhe.keycode).not.toBeNull();
    expect(yu.keycode).not.toBe(zhe.keycode);
    expect(yu.keycode).not.toBe(input.levelsOf('ä').keycode);
    // Pressing them changes nothing more: no wait at the press.
    for (const key of ['ж', 'ю', 'ж']) {
      await input.keyDown(key);
      await input.keyUp(key);
    }
    expect(await free()).toBe(before - 2);
    // A second lending of ж holds the same key.
    const again = await input.prepare('ж');
    expect(await free()).toBe(before - 2);
    await input.unprepare(again);
    expect(await free()).toBe(before - 2);
    await input.unprepare(lending);
    expect(await free()).toBe(before);
    expect(input.levelsOf('ж').keycode).toBe(input.levelsOf('ю').keycode);
    await input.flush();
    connection.close();
    await input.close();
  });

  it('announces a new keyboard when it lends keys, and nothing else of the keyboard changes (QA round four typing-01)', async () => {
    // Chrome reads the key map again only at such an announcement: the
    // display asks XKB for a key code range one shorter, then for the one
    // it has. Every key keeps its symbols, the last key code's included;
    // only the lent keys change, and they come back.
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const before = await connection.keyboardMapping();
    const lending = await input.prepare('жюa');
    const lent = await connection.keyboardMapping();
    const changed = lent
      .map((row, index) => (row.join() === before[index]?.join() ? null : index))
      .filter((index) => index !== null);
    expect(changed).toHaveLength(2);
    expect(lent.length).toBe(before.length);
    expect(lent.at(-1)).toEqual(before.at(-1));
    // The keyboard still takes every key code it took.
    await input.keyDown('ж');
    await input.keyUp('ж');
    await input.flush();
    await input.unprepare(lending);
    expect(await connection.keyboardMapping()).toEqual(before);
    connection.close();
    await input.close();
  });

  it('lends a key given back only once it has no symbol: a typing that starts meanwhile keeps its own (F252)', async () => {
    // `unprepare` frees a key at once and resets it a moment later: a
    // `prepare` in between was lent the same key, and the reset took its
    // character away (#88's lending, #96's review).
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const { minKeycode } = connection.setup;
    const first = await input.prepare('ж');
    const given = input.levelsOf('ж').keycode ?? -1;
    const giving = input.unprepare(first);
    const second = await input.prepare('ю');
    await giving;
    const lent = input.levelsOf('ю').keycode ?? -1;
    const rows = await connection.keyboardMapping();
    expect(input.levelsOf('ю').onLayout).toBe(false);
    expect(rows[lent - minKeycode]?.slice(0, 2)).toEqual([unicodeKeysym('ю'), unicodeKeysym('Ю')]);
    expect(rows[given - minKeycode]?.every((keysym) => keysym === 0)).toBe(true);
    await input.unprepare(second);
    expect(
      (await connection.keyboardMapping())[lent - minKeycode]?.every((keysym) => keysym === 0),
    ).toBe(true);
    connection.close();
    await input.close();
  });

  it('announces with one request for the shorter range, and opens its connection again after it failed (F239)', async () => {
    // #105 asked for the range again after the shorter one: a request that
    // changes nothing here and could widen a keyboard whose range differs
    // from the one read at open. And a connection that could not be opened
    // once announced nothing for the rest of the input's life.
    const probe = await X11Connection.connect(display.name);
    const xkb = (await probe.queryExtension('XKEYBOARD'))?.majorOpcode;
    const { maxKeycode } = probe.setup;
    probe.close();
    expect(xkb).toBeDefined();
    const sends = vi.spyOn(X11Connection.prototype, 'send');
    const connects = vi.spyOn(X11Connection, 'connect');
    try {
      // The highest key code each announcement asked for.
      const announced = () =>
        sends.mock.calls
          .filter(([opcode, minor]) => opcode === xkb && minor === 9)
          .map(([, , body]) => body?.[7]);
      const input = await X11Input.open(display.name);
      connects.mockRejectedValueOnce(new X11Error('cannot connect to the X server: busy'));
      const lending = await input.prepare('ж');
      expect(input.levelsOf('ж').onLayout).toBe(false);
      expect(announced()).toEqual([]);
      await input.unprepare(lending);
      expect(announced()).toEqual([maxKeycode - 1]);
      const again = await input.prepare('ю');
      await input.unprepare(again);
      expect(announced()).toEqual([maxKeycode - 1, maxKeycode - 1, maxKeycode - 1]);
      await input.close();
    } finally {
      sends.mockRestore();
      connects.mockRestore();
    }
  });

  it('announces nothing on a display without XKB, and does not look again (F239)', async () => {
    const connect = X11Connection.connect.bind(X11Connection);
    const connects = vi.spyOn(X11Connection, 'connect');
    try {
      const input = await X11Input.open(display.name);
      // The announcer's connection finds no XKB.
      connects.mockImplementationOnce(async (name) => {
        const connection = await connect(name);
        connection.queryExtension = () => Promise.resolve(null);
        return connection;
      });
      for (const text of ['ж', 'ю', 'жю']) {
        const lending = await input.prepare(text);
        await input.unprepare(lending);
      }
      // X11Input.open's own connection, and the announcer's one look.
      expect(connects).toHaveBeenCalledTimes(2);
      await input.close();
    } finally {
      connects.mockRestore();
    }
  });

  it('lends a capital its small letter’s key, typed with Shift (F244)', async () => {
    // A lent `Ñ` was typed without Shift: a person holds Shift for a
    // capital whatever the key.
    const input = await X11Input.open(display.name, { deadKeys: false });
    const connection = await X11Connection.connect(display.name);
    const { minKeycode } = connection.setup;
    const lending = await input.prepare('Ñandú ÑÉ');
    const capital = input.levelsOf('Ñ');
    expect(capital).toMatchObject({ shift: true, altGr: false, onLayout: false });
    expect(input.levelsOf('ñ')).toMatchObject({ shift: false, keycode: capital.keycode });
    expect(input.levelsOf('É')).toMatchObject({
      shift: true,
      keycode: input.levelsOf('é').keycode,
    });
    const row = (await connection.keyboardMapping())[(capital.keycode ?? 0) - minKeycode];
    expect(row?.slice(0, 2)).toEqual([unicodeKeysym('ñ'), unicodeKeysym('Ñ')]);
    // `ñ`, `é` and `ú` each have a key; `Ñ` and `É` are on theirs.
    expect(lending.characters).toEqual(['ñ', 'ú', 'é']);
    await input.keyDown('Shift');
    await input.keyDown('Ñ');
    await input.keyUp('Ñ');
    await input.keyUp('Shift');
    await input.flush();
    await input.unprepare(lending);
    // A capital past the lent keys is lent the spare key with its small letter.
    expect(input.levelsOf('Ж')).toMatchObject({
      shift: true,
      keycode: input.levelsOf('ж').keycode,
    });
    await input.keyDown('Ж');
    expect(
      (await connection.keyboardMapping())[(input.levelsOf('Ж').keycode ?? 0) - minKeycode]?.slice(
        0,
        2,
      ),
    ).toEqual([unicodeKeysym('ж'), unicodeKeysym('Ж')]);
    await input.keyUp('Ж');
    await input.flush();
    connection.close();
    await input.close();
  });

  it('types `^` and the grave accent as their dead key and the space bar where it composes (F244)', async () => {
    // A German typist types `^` with its dead key and then the space bar;
    // they were typed on a lent key.
    const composing = await X11Input.open(display.name);
    expect(composing.levelsOf('^')).toMatchObject({
      onLayout: true,
      compose: { dead: 'Dead:circumflex', base: ' ' },
    });
    expect(composing.levelsOf('`')).toMatchObject({
      onLayout: true,
      compose: { dead: 'Dead:grave', base: ' ' },
    });
    // On the layout itself: typed as it is.
    expect(composing.levelsOf('~')).toMatchObject({ onLayout: true, compose: null, altGr: true });
    const lending = await composing.prepare('a^b`c');
    expect(lending.characters).toEqual([]);
    await composing.close();
    // A browser that does not compose dead keys on the display gets a lent key, as before.
    const plain = await X11Input.open(display.name, { deadKeys: false });
    expect(plain.levelsOf('^')).toMatchObject({ onLayout: false, compose: null });
    await plain.close();
  });

  it('slips onto the keys next to a letter’s own: on the German layout as before (typing-04)', async () => {
    // The table up to F244, by character: the typos of a German persona
    // are the same, draw for draw.
    const before: Readonly<Record<string, string>> = {
      a: 'qsy',
      e: 'wrsd',
      m: 'njk',
      p: 'ol',
      s: 'awedxy',
      y: 'asx',
      z: 'tghu',
    };
    const input = await X11Input.open(display.name);
    for (const [letter, next] of Object.entries(before)) {
      expect(input.levelsOf(letter).neighbours, letter).toBe(next);
      expect(input.levelsOf(letter.toUpperCase()).neighbours, letter).toBe(next.toUpperCase());
    }
    for (const other of ['ü', 'ö', 'ß', '@', '5', ' ', 'Enter', 'é']) {
      expect(input.levelsOf(other).neighbours, other).toBeUndefined();
    }
    // A German text is planned as with the old table, draw for draw.
    const table: Readonly<Record<string, string>> = {
      ...before,
      b: 'vghn',
      c: 'xdfv',
      d: 'serfcx',
      f: 'drtgvc',
      g: 'ftzhbv',
      h: 'gzujnb',
      i: 'ujko',
      j: 'huikmn',
      k: 'jiolm',
      l: 'kop',
      n: 'bhjm',
      o: 'iklp',
      q: 'wa',
      r: 'edft',
      t: 'rfgz',
      u: 'zhji',
      v: 'cfgb',
      w: 'qase',
      x: 'ysdc',
    };
    const old = (key: string): KeyLevels => {
      const { shift, altGr, onLayout, keycode, compose } = input.levelsOf(key);
      const next = table[key.toLowerCase()];
      const neighbours = key === key.toLowerCase() ? next : next?.toUpperCase();
      return {
        shift,
        altGr,
        onLayout,
        keycode,
        compose,
        ...(neighbours === undefined ? {} : { neighbours }),
      };
    };
    const texts = [
      'Zwölf Boxkämpfer jagen Viktor quer über den großen Sylter Deich, sagt QUENTIN!',
      'Falsches Üben von Xylophonmusik quält jeden größeren Zwerg.',
      'Mit freundlichen Grüßen\r\nMaria Schmidt, Bahnhofstraße 12, 80335 München',
    ];
    // 160 personas, three texts each.
    for (let index = 0; index < 160; index += 1) {
      const seed = index.toString(16).padStart(2, '0').repeat(32);
      const profile = motorProfile(seed);
      const clumsy = { ...profile, typing: { ...profile.typing, typoRate: 0.2 } };
      for (const text of texts) {
        const plan = (levelsOf: (key: string) => KeyLevels) =>
          planTyping(text, levelsOf, clumsy, new SeededRandom(seed, 'typos'), { typos: true });
        const now = plan((key) => input.levelsOf(key));
        expect(now.typos).toBeGreaterThan(0);
        expect(now).toEqual(plan(old));
      }
    }
    await input.close();
  });

  it('caches a display that refuses XKB to the announcer, and opens a broken connection again (the review of #115)', async () => {
    // An X error at UseExtension (BadAccess) was taken for a broken
    // connection: the announcer was opened again at every lending.
    const connect = X11Connection.connect.bind(X11Connection);
    const connects = vi.spyOn(X11Connection, 'connect');
    try {
      const warn = vi.fn();
      const log = { info: vi.fn(), warn, error: vi.fn() };
      const refused = await X11Input.open(display.name, { log });
      connects.mockImplementationOnce(async (name) => {
        const connection = await connect(name);
        connection.request = () => Promise.reject(new X11Error('BadAccess', 10));
        return connection;
      });
      for (const text of ['ж', 'ю', 'жю']) {
        await refused.unprepare(await refused.prepare(text));
      }
      expect(connects).toHaveBeenCalledTimes(2);
      // Said once, not at every lending.
      expect(warn).toHaveBeenCalledTimes(1);
      expect(warn.mock.calls[0]?.[0]).toMatchObject({ x11_error_code: 10 });
      await refused.close();
      connects.mockClear();
      // A connection that broke in the middle of the same request (no
      // error code): the next lending opens it again.
      const broken = await X11Input.open(display.name, { log });
      connects.mockImplementationOnce(async (name) => {
        const connection = await connect(name);
        connection.request = () =>
          Promise.reject(new X11Error('the X server closed the connection'));
        return connection;
      });
      for (const text of ['ж', 'ю']) {
        await broken.unprepare(await broken.prepare(text));
      }
      // Open, the broken announcer, and the one opened again; a broken
      // connection is nothing to say.
      expect(connects).toHaveBeenCalledTimes(3);
      expect(warn).toHaveBeenCalledTimes(1);
      await broken.close();
    } finally {
      connects.mockRestore();
    }
  });

  it('lends the key lent at the press only once it has no symbol: a typing that starts meanwhile keeps its own (the review of #115)', async () => {
    // A key let up on the spare is reset a moment later; a character lent
    // the spare in that moment lost its symbol to the reset (as F252 for
    // the keys `prepare` lends).
    const input = await X11Input.open(display.name);
    const connection = await X11Connection.connect(display.name);
    const { minKeycode } = connection.setup;
    const spare = input.levelsOf('ж').keycode ?? -1;
    await input.keyDown('ж');
    const up = input.keyUp('ж');
    await input.keyDown('ю');
    await up;
    await input.flush();
    expect((await connection.keyboardMapping())[spare - minKeycode]?.slice(0, 2)).toEqual([
      unicodeKeysym('ю'),
      unicodeKeysym('Ю'),
    ]);
    await input.keyUp('ю');
    await input.flush();
    expect(
      (await connection.keyboardMapping())[spare - minKeycode]?.every((keysym) => keysym === 0),
    ).toBe(true);
    connection.close();
    await input.close();
  });
});

describe('the input of a display of another layout', () => {
  it('slips onto the keys next to the one meant on France’s AZERTY (typing-04)', async () => {
    // The typo table was German QWERTZ's by character for every layout: on
    // a French keyboard `y` (where QWERTZ has its `y`) for `s`.
    const { number: french, display: azerty } = await pool.start(
      { width: 800, height: 600, depth: 24 },
      { layout: 'fr' },
    );
    try {
      const input = await X11Input.open(azerty.name);
      expect(input.levelsOf('a').neighbours).toBe('zq');
      expect(input.levelsOf('q').neighbours).toBe('asw');
      expect(input.levelsOf('s').neighbours).toBe('qzedxw');
      expect(input.levelsOf('Q').neighbours).toBe('ASW');
      // `m` is right of `l` on AZERTY, a key the table does not have: no
      // typo for it, rather than one that is no neighbour.
      expect(input.levelsOf('m').neighbours).toBeUndefined();
      expect(input.levelsOf('n').neighbours).toBe('bhj');
      await input.close();
    } finally {
      await azerty.stop();
      pool.release(french);
    }
  });

  /** Starts a display with a layout for the time of `run`. */
  const onLayout = async (layout: string, run: (name: string) => Promise<void>) => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout });
    try {
      await run(started.display.name);
    } finally {
      await started.display.stop();
      pool.release(started.number);
    }
  };

  it('lends a capital whose small letter has a key of its own that key’s twin, typed with Shift (the review of #115)', async () => {
    // `Ç` on the French layout: `ç` is a key, `Ç` on no key and made by
    // no dead key. It was lent a key of its own, typed without Shift.
    await onLayout('fr', async (name) => {
      const input = await X11Input.open(name);
      const connection = await X11Connection.connect(name);
      const small = input.levelsOf('ç');
      expect(small).toMatchObject({ onLayout: true, shift: false });
      const lending = await input.prepare('Ça va, ça');
      expect(lending.characters).toEqual(['ç']);
      const capital = input.levelsOf('Ç');
      expect(capital).toMatchObject({ onLayout: false, shift: true });
      expect(capital.keycode).not.toBe(small.keycode);
      // `ç` keeps its own key.
      expect(input.levelsOf('ç').keycode).toBe(small.keycode);
      const row = (await connection.keyboardMapping())[
        (capital.keycode ?? 0) - connection.setup.minKeycode
      ];
      expect(row?.slice(0, 2)).toEqual([unicodeKeysym('ç'), unicodeKeysym('Ç')]);
      await input.unprepare(lending);
      connection.close();
      await input.close();
    });
  });

  it('types Polish, Romanian and Czech letters on their keys: the legacy symbols of Latin-2 (the review of #115)', async () => {
    // `aogonek`, `lstroke`, `abreve`: only `š` and `ž` of them were
    // known, and `ą` on the Polish layout was typed with a dead key, `ł`
    // on a lent key.
    await onLayout('pl', async (name) => {
      const input = await X11Input.open(name);
      for (const letter of Array.from('ąćęłńóśźżĄĆĘŁŃÓŚŹŻ')) {
        expect(input.levelsOf(letter), letter).toMatchObject({
          onLayout: true,
          altGr: true,
          compose: null,
        });
      }
      await input.close();
    });
    await onLayout('ro(std)', async (name) => {
      const input = await X11Input.open(name);
      for (const letter of Array.from('ăâîșțĂÂÎȘȚ')) {
        expect(input.levelsOf(letter), letter).toMatchObject({
          onLayout: true,
          altGr: false,
          compose: null,
        });
      }
      await input.close();
    });
  });

  /**
   * The letters of a language a page of that language is written with,
   * capitals with them.
   */
  const LETTERS: Readonly<Record<string, string>> = {
    de: 'abcdefghijklmnopqrstuvwxyzäöüß',
    fr: 'abcdefghijklmnopqrstuvwxyzàâæçéèêëîïôœùûüÿ',
    it: 'abcdefghijklmnopqrstuvwxyzàèéìòù',
    es: 'abcdefghijklmnopqrstuvwxyzáéíñóúü',
    pt: 'abcdefghijklmnopqrstuvwxyzàáâãçéêíóôõú',
    pl: 'abcdefghijklmnopqrstuvwxyząćęłńóśźż',
    ro: 'abcdefghijklmnopqrstuvwxyzăâîșț',
    sv: 'abcdefghijklmnopqrstuvwxyzåäöé',
    nl: 'abcdefghijklmnopqrstuvwxyz',
    en: 'abcdefghijklmnopqrstuvwxyz',
  };

  /**
   * What no key and no dead key of the layout makes, for the letters of a
   * language: lent a key, which a page hears with no `code`. Each is a
   * letter the keyboard sold there has no key for either (`œ` and `Ç` on
   * AZERTY, `Ç` on the Swiss keyboard, `æ` and `œ` on the Canadian ones).
   */
  const LENT: Readonly<Record<string, string>> = {
    'fr fr': 'œÇŒ',
    'ch(fr) fr': 'Ç',
    'ca(fr) fr': 'æœÆŒ',
  };

  it('types every letter of a persona’s language on a key or with a dead key, for every locale a persona gets (the review of #115)', async () => {
    // A Quebec persona in Camoufox, which did not compose dead keys, typed
    // `à`, `è`, `ù`, `ç`, `â`, `ê` on lent keys: in every sentence a key
    // no keyboard has. Both engines compose dead keys now; what is left
    // lent is a letter the country's keyboard has no key for either.
    const locales = [
      'de-AT',
      'nl-BE',
      'fr-BE',
      'en-CA',
      'fr-CA',
      'de-CH',
      'fr-CH',
      'it-CH',
      'de-DE',
      'es-ES',
      'fr-FR',
      'en-GB',
      'en-IE',
      'it-IT',
      'fr-LU',
      'nl-NL',
      'pl-PL',
      'pt-PT',
      'ro-RO',
      'sv-SE',
      'en-US',
      'en-XX',
      'es-MX',
      'pt-BR',
    ];
    const cases = new Map<string, string>();
    for (const locale of locales) {
      for (const os of ['linux', 'windows'] as const) {
        const language = locale.slice(0, 2);
        cases.set(`${keyboardLayoutOf(locale, os)} ${language}`, language);
      }
    }
    const found: Record<string, string> = {};
    for (const [key, language] of cases) {
      const layout = key.split(' ')[0] ?? 'us';
      await onLayout(layout, async (name) => {
        const input = await X11Input.open(name, { deadKeys: true });
        const letters = LETTERS[language] ?? '';
        const lent = Array.from(letters + letters.toUpperCase()).filter(
          (letter) => !input.levelsOf(letter).onLayout,
        );
        if (lent.length > 0) {
          found[key] = lent.join('');
        }
        await input.close();
      });
    }
    expect(found).toEqual(LENT);
  }, 30_000);
});

describe('the keyboard focus of a display', () => {
  /** Creates a window on the root, shown or not, override-redirect or not. */
  const windowMaker =
    (connection: X11Connection) =>
    (width: number, height: number, shown: boolean, overrideRedirect = false) => {
      const id = connection.newResourceId();
      const body = Buffer.alloc(overrideRedirect ? 32 : 28);
      body.writeUInt32LE(id, 0);
      body.writeUInt32LE(connection.setup.root, 4);
      body.writeUInt16LE(width, 12);
      body.writeUInt16LE(height, 14);
      // Class InputOutput (1), visual and depth copied from the parent.
      body.writeUInt16LE(1, 18);
      if (overrideRedirect) {
        // CWOverrideRedirect (0x200), set.
        body.writeUInt32LE(0x200, 24);
        body.writeUInt32LE(1, 28);
      }
      connection.send(OPCODE.createWindow, 0, body);
      if (shown) {
        const map = Buffer.alloc(4);
        map.writeUInt32LE(id, 0);
        // MapWindow (8).
        connection.send(8, 0, map);
      }
      return id;
    };
  const focusOf = async (connection: X11Connection) =>
    (await connection.request(OPCODE.getInputFocus, 0)).readUInt32LE(8);

  it('keeps the windows of a display with a menu bar below it, and moves no other', async () => {
    const geometry = { width: 800, height: 600, depth: 24 };
    const [plain, barred] = await Promise.all([
      pool.start(geometry),
      pool.start(geometry, { menuBar: 25 }),
    ]);
    const connections = await Promise.all(
      [plain, barred].map(({ display }) => X11Connection.connect(display.name)),
    );
    const [without, connection] = connections;
    if (without === undefined || connection === undefined) {
      throw new Error('no connection');
    }
    try {
      const send = (opcode: number, window: number) => {
        const body = Buffer.alloc(4);
        body.writeUInt32LE(window, 0);
        connection.send(opcode, 0, body);
      };
      const make = windowMaker(connection);
      const is = async (window: number, at: Geometry) => {
        await vi.waitFor(async () => {
          expect(await connection.geometryOf(window)).toEqual(at);
        });
      };
      // Below it before it is shown, and with the size its program gives it meanwhile.
      const page = make(400, 300, false);
      await is(page, { x: 0, y: 25, width: 400, height: 300 });
      // One its program put behind the bar goes below it as it is shown; one that is lower stays.
      connection.placeWindow(page, { x: 40, y: 3, width: 420, height: 310 });
      send(8, page);
      await is(page, { x: 40, y: 25, width: 420, height: 310 });
      const lower = make(200, 100, false);
      await is(lower, { x: 0, y: 25, width: 200, height: 100 });
      connection.placeWindow(lower, { x: 300, y: 200, width: 200, height: 100 });
      send(8, lower);
      // One made last: whoever saw it has seen the others. A menu is its program's to place.
      const menu = make(50, 60, true, true);
      const last = make(10, 10, true);
      await is(last, { x: 0, y: 25, width: 10, height: 10 });
      expect(await connection.geometryOf(menu)).toMatchObject({ x: 0, y: 0 });
      expect(await connection.geometryOf(lower)).toMatchObject({ x: 300, y: 200 });

      // One that has the whole screen covers the bar, also when it is shown again, and is below it afterwards.
      const [state, fullscreen, area] = await Promise.all([
        connection.internAtom('_NET_WM_STATE'),
        connection.internAtom('_NET_WM_STATE_FULLSCREEN'),
        connection.internAtom('_NET_WORKAREA'),
      ]);
      const ask = (action: number) => {
        const body = Buffer.alloc(40);
        body.writeUInt32LE(connection.setup.root, 0);
        body.writeUInt32LE(0x180000, 4);
        body[8] = 33;
        body[9] = 32;
        body.writeUInt32LE(page, 12);
        body.writeUInt32LE(state, 16);
        body.writeUInt32LE(action, 20);
        body.writeUInt32LE(fullscreen, 24);
        connection.send(25, 0, body);
      };
      const whole: Geometry = { x: 0, y: 0, width: 800, height: 600 };
      ask(1);
      await is(page, whole);
      send(10, page);
      send(8, page);
      await is(make(10, 10, true), { x: 0, y: 25, width: 10, height: 10 });
      expect(await connection.geometryOf(page)).toEqual(whole);
      ask(0);
      await is(page, { x: 40, y: 25, width: 420, height: 310 });

      // Nothing is said of the bar, and a display without one moves nothing.
      expect(await connection.property(connection.setup.root, area)).toEqual([]);
      const free = windowMaker(without)(400, 300, true);
      await without.sync();
      await new Promise((resolve) => setTimeout(resolve, 200));
      expect(await without.geometryOf(free)).toEqual({ x: 0, y: 0, width: 400, height: 300 });
    } finally {
      for (const [index, { display, number }] of [plain, barred].entries()) {
        connections[index]?.close();
        await display.stop();
        pool.release(number);
      }
    }
  });

  it('gives a window the whole screen when it asks, and its own place back, and touches nothing else', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 });
    const connection = await X11Connection.connect(started.display.name);
    try {
      const { root } = connection.setup;
      const atom = (name: string) => connection.internAtom(name);
      const [state, fullscreen, above, modal, supported, area] = await Promise.all([
        atom('_NET_WM_STATE'),
        atom('_NET_WM_STATE_FULLSCREEN'),
        atom('_NET_WM_STATE_ABOVE'),
        atom('_NET_WM_STATE_MODAL'),
        atom('_NET_SUPPORTED'),
        atom('_NET_WORKAREA'),
      ]);
      // Said by every display; of a work area only one that was given one speaks.
      expect(await connection.property(root, supported)).toEqual(
        expect.arrayContaining([state, fullscreen]),
      );
      expect(await connection.property(root, supported)).not.toContain(area);
      expect(await connection.property(root, area)).toEqual([]);

      /** Asks the desktop as a program does: a ClientMessage to the root's watchers. */
      const ask = (window: number, action: number, first: number, second = 0, type = state) => {
        const body = Buffer.alloc(40);
        body.writeUInt32LE(root, 0);
        // SubstructureNotify and SubstructureRedirect.
        body.writeUInt32LE(0x180000, 4);
        body[8] = 33;
        body[9] = 32;
        body.writeUInt32LE(window, 12);
        body.writeUInt32LE(type, 16);
        [action, first, second, 1].forEach((value, index) => {
          body.writeUInt32LE(value, 20 + index * 4);
        });
        // SendEvent (25).
        connection.send(25, 0, body);
      };
      const make = windowMaker(connection);
      const place: Geometry = { x: 40, y: 30, width: 400, height: 300 };
      const whole: Geometry = { x: 0, y: 0, width: 800, height: 600 };
      const page = make(400, 300, true);
      connection.placeWindow(page, place);
      const front = make(200, 100, true);
      connection.setInputFocus(front);
      const states = Buffer.alloc(4);
      states.writeUInt32LE(modal, 0);
      connection.changeProperty(page, state, 4, 32, states);
      const becomes = async (at: Geometry, has: number[]) => {
        await vi.waitFor(async () => {
          expect(await connection.geometryOf(page)).toEqual(at);
          expect(await connection.property(page, state)).toEqual(has);
        });
      };

      // Asked for twice, it still knows the first place.
      ask(page, 1, fullscreen);
      ask(page, 1, fullscreen);
      await becomes(whole, [modal, fullscreen]);
      ask(page, 0, fullscreen);
      await becomes(place, [modal]);
      // Its place is known still after it was hidden and shown again meanwhile.
      ask(page, 1, fullscreen);
      await becomes(whole, [modal, fullscreen]);
      const shown = Buffer.alloc(4);
      shown.writeUInt32LE(page, 0);
      // UnmapWindow (10), MapWindow (8).
      connection.send(10, 0, shown);
      connection.send(8, 0, shown);
      ask(page, 0, fullscreen);
      await becomes(place, [modal]);
      // One whose program dropped the state meanwhile is answered as any.
      ask(page, 1, fullscreen);
      await becomes(whole, [modal, fullscreen]);
      connection.send(10, 0, shown);
      connection.changeProperty(page, state, 4, 32, states);
      connection.send(8, 0, shown);
      ask(page, 1, fullscreen);
      await becomes(whole, [modal, fullscreen]);
      ask(page, 0, fullscreen);
      await becomes(place, [modal]);
      // Turned round, also as the second of two states.
      ask(page, 2, above, fullscreen);
      await becomes(whole, [modal, fullscreen]);
      ask(page, 2, fullscreen);
      await becomes(place, [modal]);
      // The way back asked for before the way there was done.
      ask(page, 1, fullscreen);
      ask(page, 0, fullscreen);
      // Another state, another message and a window that is not there: nothing, and the next one is answered.
      ask(page, 1, above);
      ask(page, 1, fullscreen, 0, modal);
      ask(0x7fff_fff0, 1, fullscreen);
      ask(front, 1, fullscreen);
      await vi.waitFor(async () => {
        expect(await connection.geometryOf(front)).toEqual(whole);
      });
      await becomes(place, [modal]);
      // Neither raised nor given the keyboard.
      expect((await connection.queryTree(root)).at(-1)).toBe(front);
      expect(await focusOf(connection)).toBe(front);
      ask(page, 1, fullscreen);
      await becomes(whole, [modal, fullscreen]);
      expect((await connection.queryTree(root)).at(-1)).toBe(front);
      expect(await focusOf(connection)).toBe(front);

      // A window that has the number of one that went has a place of its own.
      const went = Buffer.alloc(4);
      went.writeUInt32LE(front, 0);
      // DestroyWindow (4).
      connection.send(4, 0, went);
      vi.spyOn(connection, 'newResourceId').mockReturnValueOnce(front);
      expect(make(300, 200, true)).toBe(front);
      for (const [action, at] of [
        [1, whole],
        [0, { x: 0, y: 0, width: 300, height: 200 }],
      ] as const) {
        ask(front, action, fullscreen);
        await vi.waitFor(async () => {
          expect(await connection.geometryOf(front)).toEqual(at);
        });
      }
    } finally {
      connection.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('gives the largest window shown the focus, as a window manager does, and says when none is shown', async () => {
    // Firefox composes dead keys only in a window with the focus, which no
    // window manager gives it on a bare display (the review of #115).
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const connection = await X11Connection.connect(started.display.name);
    try {
      expect(await focusTopWindow(started.display.name, 0)).toBeNull();
      const { root } = connection.setup;
      const make = windowMaker(connection);
      // Two windows shown, one hidden that is larger still, and a menu
      // (override-redirect) larger than both, which no window manager focuses.
      make(200, 100, true);
      const large = make(640, 480, true);
      make(800, 600, false);
      const menu = make(700, 560, true, true);
      await connection.sync();
      // With the one the display itself keeps, which is never shown.
      expect(await connection.queryTree(root)).toHaveLength(5);
      expect(await connection.windowState(large)).toEqual({
        viewable: true,
        overrideRedirect: false,
        x: 0,
        y: 0,
        width: 640,
        height: 480,
      });
      expect((await connection.windowState(menu)).overrideRedirect).toBe(true);
      expect(await focusTopWindow(started.display.name)).toBe(large);
      expect(await focusOf(connection)).toBe(large);
    } finally {
      connection.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('looks again when the window it chose goes before it has the focus (the review of #115)', async () => {
    // A BadWindow or BadMatch from the focus failed Firefox's launch.
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const connection = await X11Connection.connect(started.display.name);
    try {
      const make = windowMaker(other);
      const doomed = make(640, 480, true);
      const stays = make(320, 240, true);
      await other.sync();
      // The first focus goes to a window destroyed just before it, on the
      // same connection, so that the server sees the two in that order.
      const focus = connection.setInputFocus.bind(connection);
      let first = true;
      vi.spyOn(connection, 'setInputFocus').mockImplementation((window) => {
        if (first) {
          first = false;
          const body = Buffer.alloc(4);
          body.writeUInt32LE(doomed, 0);
          // DestroyWindow (4).
          connection.send(4, 0, body);
        }
        focus(window);
      });
      const chosen = await focusTopWindowOn(connection, 2000);
      expect(chosen).toBe(stays);
      expect(await focusOf(connection)).toBe(stays);
      // An error that is not the window's still fails.
      vi.spyOn(connection, 'sync').mockRejectedValueOnce(new X11Error('broken'));
      await expect(focusTopWindowOn(connection, 0)).rejects.toThrow('broken');
    } finally {
      connection.close();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  /** A log that keeps what was warned of. */
  const warnedLog = () => {
    const warned: string[] = [];
    return {
      warned,
      log: { ...silentLog, warn: (_fields: object, message: string) => warned.push(message) },
    };
  };
  const stackOf = async (connection: X11Connection) =>
    (await connection.queryTree(connection.setup.root)).filter((window) => window !== 0);

  it('raises the window it gives the focus above the others, as a window manager does (F281)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const connection = await X11Connection.connect(started.display.name);
    try {
      const make = windowMaker(connection);
      const browser = make(800, 600, true);
      // A window a page opened at its own size, shown above the browser's.
      const popup = make(500, 400, true);
      await connection.sync();
      expect((await stackOf(connection)).at(-1)).toBe(popup);
      expect(await activateWindowOn(connection, browser)).toBe(true);
      expect((await stackOf(connection)).at(-1)).toBe(browser);
      expect(await connection.inputFocus()).toBe(browser);
      // One that went takes nothing, and says so.
      const body = Buffer.alloc(4);
      body.writeUInt32LE(popup, 0);
      connection.send(4, 0, body);
      expect(await activateWindowOn(connection, popup)).toBe(false);
      expect(await connection.inputFocus()).toBe(browser);
    } finally {
      connection.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('leaves the browser’s own menus above the window it raises, and takes the fresh tab’s window over one a page opened (F271’s review)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    try {
      // The desktop's own, which is never shown.
      const own = await stackOf(other);
      const make = windowMaker(other);
      const tab = make(400, 300, true);
      const popup = make(500, 400, true);
      // A list the browser shows for a page's select: override-redirect.
      const list = make(100, 100, true, true);
      await other.sync();
      const windows = new WindowFocus(started.display.name, silentLog, tab);
      expect(await windows.activate()).toBe(tab);
      expect(await stackOf(other)).toEqual([...own, popup, tab, list]);
      // Raised already: the stack stays as it is.
      expect(await windows.activate()).toBe(tab);
      expect(await stackOf(other)).toEqual([...own, popup, tab, list]);
      // While the fresh tab opens, a page of the tab before opens a larger
      // window: the fresh tab's is the one of the tab's size.
      const before = await windows.shown();
      make(700, 500, true);
      const fresh = make(400, 300, true);
      await other.sync();
      await windows.adopt(before);
      expect(windows.current).toBe(fresh);
    } finally {
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('gives the open tab’s window the focus, not the largest, and takes a fresh tab’s window for it (F271)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const { warned, log } = warnedLog();
    try {
      const make = windowMaker(other);
      const tab = make(400, 300, true);
      const large = make(800, 600, true);
      await other.sync();
      const windows = new WindowFocus(started.display.name, log, tab);
      expect(await windows.activate()).toBe(tab);
      expect(await other.inputFocus()).toBe(tab);
      expect((await stackOf(other)).at(-1)).toBe(tab);
      // A fresh tab comes in a window of its own; the one before is going.
      const before = await windows.shown();
      // Bottom of the stack first: the tab's window was raised above the larger one.
      expect(before).toEqual([large, tab]);
      const fresh = make(600, 500, true);
      await other.sync();
      await windows.adopt(before);
      expect(windows.current).toBe(fresh);
      expect(await windows.activate()).toBe(fresh);
      expect(await other.inputFocus()).toBe(fresh);
      // Nothing new shown: the window known stays.
      await windows.adopt(await windows.shown(), 0);
      expect(windows.current).toBe(fresh);
      expect(warned).toEqual(['no window was shown for the fresh tab']);
      // Where it went, the largest shown takes its place, and it is said.
      const body = Buffer.alloc(4);
      body.writeUInt32LE(fresh, 0);
      other.send(4, 0, body);
      await other.sync();
      expect(await windows.activate()).toBe(large);
      expect(windows.current).toBe(large);
      expect(warned.at(-1)).toContain('went');
    } finally {
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('gives a window that opens the focus at once, and the open tab’s window as that one goes (F282)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const { warned, log } = warnedLog();
    const focused = async (window: number) => {
      await vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(window);
      });
    };
    const destroy = (window: number) => {
      const body = Buffer.alloc(4);
      body.writeUInt32LE(window, 0);
      other.send(4, 0, body);
    };
    try {
      const make = windowMaker(other);
      const tab = make(400, 300, true);
      await other.sync();
      const windows = new WindowFocus(started.display.name, log, tab);
      expect(await windows.activate()).toBe(tab);
      await windows.watch();
      const popup = make(200, 100, true);
      await focused(popup);
      expect(windows.beside).toBe(true);
      destroy(popup);
      await focused(tab);
      expect(windows.beside).toBe(false);
      // A menu takes nothing.
      const menu = make(200, 100, true, true);
      await other.sync();
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect(await other.inputFocus()).toBe(tab);
      destroy(menu);
      // Back at the tab, a window that then goes behind it changes nothing.
      const behind = make(200, 100, true);
      await focused(behind);
      expect(await windows.activate()).toBe(tab);
      expect(windows.beside).toBe(true);
      destroy(behind);
      await other.sync();
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect(await other.inputFocus()).toBe(tab);
      // The focus of one that goes falls to none (0), never to the window
      // under the pointer, which would have it, lose it and have it again.
      const last = make(200, 100, true);
      await focused(last);
      // One that has the focus though the tab was given it since, as where a
      // window opens just as the persona is back: the tab has it next too.
      expect(await windows.activate()).toBe(tab);
      other.setInputFocus(last, 'none');
      destroy(last);
      await focused(tab);
      // One that took the focus itself, as Firefox may: it falls to the root
      // (revert to Parent, 2), which is no window's.
      const own = make(200, 100, true);
      await focused(own);
      const taken = Buffer.alloc(8);
      taken.writeUInt32LE(own, 0);
      other.send(OPCODE.setInputFocus, 2, taken);
      destroy(own);
      await focused(tab);
      // One that opens and goes while the focus of the one before is given back.
      const activate = windows.activate.bind(windows);
      const spy = vi.spyOn(windows, 'activate').mockImplementationOnce(async () => {
        const given = await activate();
        const second = make(200, 100, true);
        await focused(second);
        destroy(second);
        await other.sync();
        await new Promise((resolve) => setTimeout(resolve, 100));
        return given;
      });
      const first = make(200, 100, true);
      await focused(first);
      destroy(first);
      await vi.waitFor(() => {
        expect(spy).toHaveBeenCalledTimes(2);
      });
      await focused(tab);
      spy.mockRestore();
      // Where the tab's own window went meanwhile, the largest one shown has it.
      const rest = make(300, 200, true);
      await focused(rest);
      const over = make(200, 100, true);
      await focused(over);
      destroy(tab);
      destroy(over);
      await focused(rest);
      expect(windows.current).toBe(rest);
      expect(warned.splice(0)).toEqual([
        "the open tab's window went: the largest window shown has the keyboard focus",
      ]);
      const end = make(200, 100, true);
      await focused(end);
      windows.end();
      destroy(end);
      await other.sync();
      expect(await other.inputFocus()).toBe(0);
      // Watched no more: a window that opens takes nothing.
      make(200, 100, true);
      await other.sync();
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect(await other.inputFocus()).toBe(0);
      expect(warned).toEqual([]);
    } finally {
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('looks again where a window goes while the focus of another is given back (F282)', async () => {
    // Two windows, and a display whose answer about the focus is held until
    // the second went: it says of the second that it has the focus.
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const { warned, log } = warnedLog();
    const windows = new WindowFocus(started.display.name, log);
    try {
      const make = windowMaker(other);
      const tab = make(400, 300, true);
      await other.sync();
      expect(await windows.activate()).toBe(tab);
      await windows.watch();
      const destroy = (window: number) => {
        const body = Buffer.alloc(4);
        body.writeUInt32LE(window, 0);
        other.send(4, 0, body);
      };
      const { watching } = windows as unknown as { watching: X11Connection };
      const first = make(200, 100, true);
      const second = make(300, 100, true);
      await vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(second);
      });
      const asks = vi.spyOn(watching, 'inputFocus');
      const real = X11Connection.prototype.inputFocus.bind(watching);
      asks.mockImplementationOnce(async () => {
        const answer = await real();
        destroy(second);
        await other.sync();
        await new Promise((resolve) => setTimeout(resolve, 100));
        return answer;
      });
      destroy(first);
      await vi.waitFor(async () => {
        expect(asks).toHaveBeenCalled();
        expect(await other.inputFocus()).toBe(tab);
      });
      expect(windows.beside).toBe(false);
      // No window left at all: said once, not for every look.
      const last = make(200, 100, true);
      await vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(last);
      });
      destroy(tab);
      destroy(last);
      await vi.waitFor(
        () => {
          expect(warned).toHaveLength(1);
        },
        { timeout: 3000 },
      );
      await new Promise((resolve) => setTimeout(resolve, 700));
      expect(warned).toHaveLength(1);
    } finally {
      windows.end();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('reads of a window that opens what a window manager reads (F282)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const windows = new WindowFocus(started.display.name, silentLog);
    try {
      const make = windowMaker(other);
      const tab = make(400, 300, true);
      await other.sync();
      expect(await windows.activate()).toBe(tab);
      await windows.watch();
      const units = (...values: number[]) => {
        const data = Buffer.alloc(values.length * 4);
        values.forEach((value, index) => data.writeUInt32LE(value, index * 4));
        return data;
      };
      const show = async (window: number) => {
        // MapWindow (8).
        other.send(8, 0, units(window));
        await other.sync();
        await new Promise((resolve) => setTimeout(resolve, 100));
        const had = await other.inputFocus();
        const { beside } = windows;
        // DestroyWindow (4).
        other.send(4, 0, units(window));
        await vi.waitFor(async () => {
          expect(await other.inputFocus()).toBe(tab);
          expect(windows.beside).toBe(false);
        });
        return [had === window, beside];
      };
      const set = async (window: number, name: string, value: Buffer) => {
        // CARDINAL (6), whatever it is: nobody here reads the type.
        other.changeProperty(window, await other.internAtom(name), 6, 32, value);
      };
      const typed = async (type: string) => {
        const window = make(200, 100, false);
        await set(window, '_NET_WM_WINDOW_TYPE', units(await other.internAtom(type)));
        return show(window);
      };
      expect(await show(make(200, 100, false))).toEqual([true, true]);
      expect(await typed('_NET_WM_WINDOW_TYPE_NORMAL')).toEqual([true, true]);
      // A dialog of the browser's is no page's: nobody waits for its page.
      expect(await typed('_NET_WM_WINDOW_TYPE_DIALOG')).toEqual([true, false]);
      expect(await typed('_NET_WM_WINDOW_TYPE_NOTIFICATION')).toEqual([false, false]);
      const deaf = make(200, 100, false);
      await set(deaf, 'WM_HINTS', units(1, 0));
      expect(await show(deaf)).toEqual([false, false]);
      const hears = make(200, 100, false);
      await set(hears, 'WM_HINTS', units(1, 1));
      expect(await show(hears)).toEqual([true, true]);
      const quiet = make(200, 100, false);
      await set(quiet, '_NET_WM_USER_TIME', units(0));
      expect(await show(quiet)).toEqual([false, false]);
      // As GTK has it: the time is a hidden window's.
      const keeper = other.createHiddenWindow();
      await set(keeper, '_NET_WM_USER_TIME', units(0));
      const kept = make(200, 100, false);
      await set(kept, '_NET_WM_USER_TIME_WINDOW', units(keeper));
      expect(await show(kept)).toEqual([false, false]);
      // One that names a window that went is read without it.
      const stale = make(200, 100, false);
      await set(stale, '_NET_WM_USER_TIME_WINDOW', units(keeper + 1000));
      expect(await show(stale)).toEqual([true, true]);
    } finally {
      windows.end();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('gives the windows of a browser that starts the focus as they are shown, and counts none of them beside the open tab’s', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const { warned, log } = warnedLog();
    const windows = new WindowFocus(started.display.name, log);
    const units = (value: number) => {
      const data = Buffer.alloc(4);
      data.writeUInt32LE(value, 0);
      return data;
    };
    const has = (window: number) =>
      vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(window);
      });
    const rest = async () => {
      await other.sync();
      await new Promise((resolve) => setTimeout(resolve, 100));
    };
    try {
      const make = windowMaker(other);
      await windows.watch();
      const blank = make(400, 300, true);
      await other.sync();
      await has(blank);
      // A menu, and a window that asks for no focus, take none now either.
      make(200, 100, true, true);
      const quiet = make(200, 100, false);
      other.changeProperty(quiet, await other.internAtom('_NET_WM_USER_TIME'), 6, 32, units(0));
      // MapWindow (8).
      other.send(8, 0, units(quiet));
      await rest();
      expect(await other.inputFocus()).toBe(blank);
      // It goes before another is shown: the one that wants no focus is not taken for the tab's.
      // DestroyWindow (4).
      other.send(4, 0, units(blank));
      await rest();
      expect(await other.inputFocus()).toBe(0);
      expect(windows.current).toBeNull();
      expect(warned).toEqual([]);
      // Another of the browser's, which stays.
      const second = make(300, 100, true);
      await other.sync();
      await has(second);
      const tab = make(400, 300, true);
      await other.sync();
      await has(tab);
      // One the browser keeps for itself and never shows.
      make(10, 10, false);
      await rest();
      expect(await other.inputFocus()).toBe(tab);
      expect(windows.current).toBeNull();
      expect(await windows.activate()).toBe(tab);
      expect(windows.beside).toBe(false);
      expect(windows.awaited).toBe(false);
      expect(await windows.keys()).toBe(true);
      // From now on one that opens is beside it.
      const popup = make(200, 100, true);
      await other.sync();
      await has(popup);
      expect(windows.beside).toBe(true);
      other.send(4, 0, units(popup));
      await other.sync();
      await has(tab);
      expect(warned).toEqual([]);
    } finally {
      windows.end();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('gives the focus back also where the launch found no window in time', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const { warned, log } = warnedLog();
    const windows = new WindowFocus(started.display.name, log);
    const has = (window: number) =>
      vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(window);
      });
    try {
      const make = windowMaker(other);
      await windows.watch();
      expect(await windows.activate(0)).toBeNull();
      expect(warned).toEqual(['no window was shown to give the keyboard focus']);
      // The tab's comes late, and a page opens one that goes.
      const tab = make(400, 300, true);
      await other.sync();
      await has(tab);
      const popup = make(200, 100, true);
      await other.sync();
      await has(popup);
      const gone = Buffer.alloc(4);
      gone.writeUInt32LE(popup, 0);
      // DestroyWindow (4).
      other.send(4, 0, gone);
      await other.sync();
      await has(tab);
      await vi.waitFor(() => {
        expect(windows.current).toBe(tab);
      });
      expect(windows.beside).toBe(false);
      expect(warned).toHaveLength(1);
    } finally {
      windows.end();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('tells of a window as it is made, and says when the keys are the open tab’s again (F282)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const windows = new WindowFocus(started.display.name, silentLog);
    const units = (window: number) => {
      const data = Buffer.alloc(4);
      data.writeUInt32LE(window, 0);
      return data;
    };
    const came = (times: number) =>
      vi.waitFor(() => {
        expect(windows.comings).toBe(times);
      });
    try {
      const make = windowMaker(other);
      const tab = make(400, 300, true);
      await other.sync();
      // Nobody watches yet: nobody can say, and nothing is held up.
      expect([windows.comings, await windows.keys()]).toEqual([0, true]);
      expect(await windows.activate()).toBe(tab);
      await windows.watch();
      expect([windows.comings, await windows.keys()]).toEqual([0, true]);
      const window = make(200, 100, false);
      await other.sync();
      await came(1);
      // It has no focus yet, and the page has it still.
      expect([await other.inputFocus(), await windows.keys()]).toEqual([tab, false]);
      other.send(8, 0, units(window));
      await vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(window);
      });
      expect(await windows.keys()).toBe(false);
      expect(await windows.activate()).toBe(tab);
      expect(await windows.keys()).toBe(true);
      other.send(4, 0, units(window));
      // One that goes before it is shown is no more on its way.
      const short = make(200, 100, false);
      await came(2);
      expect(await windows.keys()).toBe(false);
      other.send(4, 0, units(short));
      await vi.waitFor(async () => {
        expect(await windows.keys()).toBe(true);
      });
      // Nor is one that is shown and wants no focus.
      const quiet = make(200, 100, false);
      other.changeProperty(quiet, await other.internAtom('_NET_WM_USER_TIME'), 6, 32, units(0));
      other.send(8, 0, units(quiet));
      await came(3);
      await vi.waitFor(async () => {
        expect(await windows.keys()).toBe(true);
      });
      // One that is never shown is waited for no longer than windows take.
      const hidden = make(200, 100, false);
      await came(4);
      const from = performance.now();
      await vi.waitFor(async () => {
        expect(await windows.keys()).toBe(true);
      }, 5000);
      expect(performance.now() - from).toBeGreaterThan(1500);
      // Shown after that, it is on its way once more.
      other.send(8, 0, units(hidden));
      await came(5);
      await vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(hidden);
      });
      expect(await windows.keys()).toBe(false);
      // A menu is no window to wait for.
      const menu = make(100, 100, true, true);
      await other.sync();
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect(windows.comings).toBe(5);
      other.send(4, 0, units(menu));
    } finally {
      windows.end();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  }, 20_000);

  it('takes the focus from the open tab’s window for a moment and gives it back, and only where it has it alone (F668)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const windows = new WindowFocus(started.display.name, silentLog);
    const units = (window: number) => {
      const data = Buffer.alloc(4);
      data.writeUInt32LE(window, 0);
      return data;
    };
    const has = (window: number) =>
      vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(window);
      });
    try {
      const make = windowMaker(other);
      const tab = make(400, 300, true);
      await other.sync();
      expect(await windows.activate()).toBe(tab);
      // Nobody watches: nothing is taken.
      expect([await windows.leave(10), await other.inputFocus()]).toEqual([false, tab]);
      await windows.watch();
      const from = performance.now();
      const away = windows.leave(400);
      await has(0);
      expect(await windows.keys()).toBe(false);
      expect(await away).toBe(true);
      expect(performance.now() - from).toBeGreaterThanOrEqual(390);
      expect(await other.inputFocus()).toBe(tab);
      // One that opens meanwhile keeps what it is given.
      const second = windows.leave(400);
      await has(0);
      const window = make(200, 100, true);
      await has(window);
      expect([await second, await other.inputFocus()]).toEqual([false, window]);
      // Beside it nothing is taken either, though the open tab's has the focus.
      expect(await windows.activate()).toBe(tab);
      expect([await windows.leave(10), await other.inputFocus()]).toEqual([false, tab]);
      other.send(4, 0, units(window));
      await vi.waitFor(async () => {
        expect(await windows.leave(10)).toBe(true);
      });
      expect(await other.inputFocus()).toBe(tab);
    } finally {
      windows.end();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  }, 20_000);

  it('tells the browser’s window to choose a file in from any other, and gives it the keys', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const units = (value: number) => {
      const data = Buffer.alloc(4);
      data.writeUInt32LE(value, 0);
      return data;
    };
    const window = await FileWindow.on(started.display.name);
    const input = await X11Input.open(started.display.name);
    try {
      const make = windowMaker(other);
      const set = async (id: number, name: string, value: string) => {
        const data = units(await other.internAtom(value));
        other.changeProperty(id, await other.internAtom(name), 4, 32, data);
      };
      const tab = make(400, 300, true);
      other.setInputFocus(tab);
      // A menu, a dialog that is not modal, and one not shown yet.
      make(100, 200, true, true);
      await set(make(200, 100, true), '_NET_WM_WINDOW_TYPE', '_NET_WM_WINDOW_TYPE_DIALOG');
      const chooser = make(300, 200, false);
      await set(chooser, '_NET_WM_WINDOW_TYPE', '_NET_WM_WINDOW_TYPE_DIALOG');
      await set(chooser, '_NET_WM_STATE', '_NET_WM_STATE_MODAL');
      await other.sync();
      expect(await window.shown()).toBe(false);
      expect(await window.takesKeys()).toBe(false);
      expect(await other.inputFocus()).toBe(tab);
      other.send(8, 0, units(chooser));
      await other.sync();
      expect(await window.shown()).toBe(true);
      expect(await window.takesKeys()).toBe(true);
      expect(await other.inputFocus()).toBe(chooser);
      // At its foot, and in no window that is none.
      expect(await window.emptySpot(chooser)).toEqual({ x: 75, y: 177 });
      expect(await window.emptySpot(tab)).toBeNull();
      expect(await window.emptySpot(0)).toBeNull();
      // UnmapWindow (10).
      other.send(10, 0, units(chooser));
      await other.sync();
      expect(await window.shown()).toBe(false);
      expect(await window.emptySpot(chooser)).toBeNull();
      // It opens between the look and the press: the press is told to be its own.
      await input.pointerMove(280, 20);
      const looks = {
        shown: async () => {
          other.send(8, 0, units(chooser));
          await other.sync();
          return false;
        },
        takesKeys: () => window.takesKeys(),
        emptySpot: (id: number) => window.emptySpot(id),
        close: () => undefined,
      };
      const beside = new InputBesideFileWindow(input, looks);
      expect(await input.windowUnderPointer()).toBe(tab);
      await beside.buttonDown('left');
      expect(await input.windowUnderPointer()).toBe(chooser);
      await expect(beside.buttonUp('left')).rejects.toBeInstanceOf(InputCovered);
      expect(await input.pointerPosition()).toEqual({ x: 280, y: 20 });
      // One that opens after the press has nothing of it.
      other.send(10, 0, units(chooser));
      await other.sync();
      const after = new InputBesideFileWindow(input, {
        ...looks,
        shown: () => Promise.resolve(false),
      });
      await after.buttonDown('left');
      other.send(8, 0, units(chooser));
      await other.sync();
      await after.buttonUp('left');
      await input.flush();
    } finally {
      await input.close();
      window.close();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('gives a window no focus while a modal dialog of its own is open, nor the dialog the keys (F282)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const { warned, log } = warnedLog();
    const windows = new WindowFocus(started.display.name, log);
    const units = (value: number) => {
      const data = Buffer.alloc(4);
      data.writeUInt32LE(value, 0);
      return data;
    };
    const focused = async (window: number) => {
      await vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(window);
      });
    };
    const atom = (name: string) => other.internAtom(name);
    try {
      const make = windowMaker(other);
      // The tab's before, say: it was there before the watch, and is no page's that opened.
      const elsewhere = make(210, 100, true);
      const tab = make(400, 300, true);
      await other.sync();
      expect(await windows.activate()).toBe(tab);
      await windows.watch();
      const dialog = async (of: number, quiet = false) => {
        const window = make(200, 100, false);
        if (quiet) {
          // `WM_HINTS`: it takes no input.
          const hints = Buffer.concat([units(1), units(0)]);
          other.changeProperty(window, await atom('WM_HINTS'), 35, 32, hints);
        }
        const type = await atom('_NET_WM_WINDOW_TYPE_DIALOG');
        other.changeProperty(window, await atom('_NET_WM_WINDOW_TYPE'), 4, 32, units(type));
        const modal = await atom('_NET_WM_STATE_MODAL');
        other.changeProperty(window, await atom('_NET_WM_STATE'), 4, 32, units(modal));
        other.changeProperty(window, await atom('WM_TRANSIENT_FOR'), 33, 32, units(of));
        other.send(8, 0, units(window));
        return window;
      };
      // One of another window takes nothing from the tab's.
      const { modals } = windows as unknown as { modals: Map<number, number> };
      const foreign = await dialog(elsewhere);
      await vi.waitFor(() => {
        expect([...modals]).toEqual([[foreign, elsewhere]]);
      });
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect(await other.inputFocus()).toBe(tab);
      expect(windows.held).toBe(false);
      expect(await windows.activate()).toBe(tab);
      // One of its own does, and the tab's is raised above it.
      const chooser = await dialog(tab);
      await focused(0);
      expect(windows.held).toBe(true);
      expect(await other.queryTree(other.setup.root)).toContain(chooser);
      expect((await other.queryTree(other.setup.root)).at(-1)).toBe(tab);
      expect(await windows.activate()).toBeNull();
      expect(await other.inputFocus()).toBe(0);
      expect((await other.queryTree(other.setup.root)).at(-1)).toBe(tab);
      expect(windows.beside).toBe(false);
      expect(await windows.withheld()).toBe(true);
      // From a page's window the persona goes back, to a page that has none
      // still; until then that window has the keys, not the dialog alone.
      const popup = make(300, 100, true);
      await focused(popup);
      expect(windows.held).toBe(true);
      expect(await windows.withheld()).toBe(false);
      expect(await windows.activate()).toBeNull();
      expect(await other.inputFocus()).toBe(0);
      expect(await windows.withheld()).toBe(true);
      // Of the pointer or the root, the window under the pointer has the keys.
      for (const nobodys of [1, other.setup.root]) {
        other.setInputFocus(nobodys);
        await other.sync();
        expect(await windows.withheld()).toBe(false);
      }
      // So it is as a window goes that took the focus itself: none has it then.
      const taker = make(310, 100, true);
      await focused(taker);
      other.setInputFocus(taker, 'pointer');
      other.send(4, 0, units(taker));
      await focused(0);
      expect(await windows.withheld()).toBe(true);
      // One that opens as the tab's window is given the focus is seen after.
      const holds = vi.spyOn(windows as unknown as { holds: () => boolean }, 'holds');
      holds.mockReturnValueOnce(false);
      expect(await windows.activate()).toBeNull();
      expect(holds.mock.calls.length).toBeGreaterThan(2);
      expect(await other.inputFocus()).toBe(0);
      holds.mockRestore();
      other.send(4, 0, units(popup));
      await vi.waitFor(() => {
        expect(windows.beside).toBe(false);
      });
      // For the key that closes it the dialog has them, and none has again where it stays (F292).
      expect(await windows.giveKeys()).toBe(true);
      expect(await other.inputFocus()).toBe(chooser);
      expect(await windows.withheld()).toBe(false);
      await windows.takeKeys();
      expect(await other.inputFocus()).toBe(0);
      expect(await windows.withheld()).toBe(true);
      expect(await windows.giveKeys()).toBe(true);
      // As the dialog goes, the tab's window has the focus again.
      other.send(4, 0, units(chooser));
      await focused(tab);
      expect(windows.held).toBe(false);
      expect(await windows.withheld()).toBe(false);
      // Without one nothing is given the keys or loses them.
      expect(await windows.giveKeys()).toBe(false);
      await windows.takeKeys();
      expect(await other.inputFocus()).toBe(tab);
      // One that asks for no focus keeps its window from input all the same.
      const quiet = await dialog(tab, true);
      await focused(0);
      expect(windows.held).toBe(true);
      other.send(4, 0, units(quiet));
      await focused(tab);
      // Raised above the dialog also where the window it was to come above went meanwhile.
      const { watching: watched } = windows as unknown as { watching: X11Connection };
      const raise = watched.raiseWindow.bind(watched);
      const raises = vi.spyOn(watched, 'raiseWindow').mockImplementationOnce((window) => {
        raise(window, quiet);
      });
      const above = await dialog(tab);
      await vi.waitFor(async () => {
        expect(raises).toHaveBeenCalledTimes(2);
        expect(await other.queryTree(other.setup.root)).toContain(above);
        expect((await other.queryTree(other.setup.root)).at(-1)).toBe(tab);
      });
      raises.mockRestore();
      other.send(4, 0, units(above));
      await focused(tab);
      // Nothing tells of a dialog's end once the watch broke: it keeps nothing then.
      await dialog(tab);
      await focused(0);
      const { watching } = windows as unknown as { watching: X11Connection };
      watching.close();
      await vi.waitFor(() => {
        expect(windows.held).toBe(false);
      });
      expect(await windows.activate()).toBe(tab);
      expect(warned.splice(0)).toEqual(['the windows of the display are watched no more']);
      // The window that takes the place of one that went may have a dialog too.
      modals.clear();
      modals.set(foreign, elsewhere);
      other.send(4, 0, units(tab));
      await other.sync();
      for (const window of await other.queryTree(other.setup.root)) {
        if (window !== elsewhere) {
          other.send(4, 0, units(window));
        }
      }
      await other.sync();
      expect(await windows.activate()).toBeNull();
      expect(windows.current).toBe(elsewhere);
      expect(await other.inputFocus()).toBe(0);
      expect(warned.splice(0)).toHaveLength(1);
      expect(warned).toEqual([]);
    } finally {
      windows.end();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('knows of a page’s window for as long as it is there, whichever is raised (F282)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const other = await X11Connection.connect(started.display.name);
    const windows = new WindowFocus(started.display.name, silentLog);
    const focused = async (window: number) => {
      await vi.waitFor(async () => {
        expect(await other.inputFocus()).toBe(window);
      });
    };
    const destroy = (window: number) => {
      const body = Buffer.alloc(4);
      body.writeUInt32LE(window, 0);
      other.send(4, 0, body);
    };
    try {
      const make = windowMaker(other);
      const tab = make(400, 300, true);
      await other.sync();
      expect(await windows.activate()).toBe(tab);
      await windows.watch();
      expect(windows.beside).toBe(false);
      const first = make(200, 100, true);
      await focused(first);
      const second = make(300, 100, true);
      await focused(second);
      // The end of one gives the tab the focus, and leaves the other.
      destroy(second);
      await focused(tab);
      expect(windows.beside).toBe(true);
      expect(await windows.activate()).toBe(tab);
      expect(windows.beside).toBe(true);
      destroy(first);
      await vi.waitFor(() => {
        expect(windows.beside).toBe(false);
      });
    } finally {
      windows.end();
      other.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('knows a window that is greyed out as a whole from a bright one and from a dark one (F389)', async () => {
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const connection = await X11Connection.connect(started.display.name);
    const { log } = warnedLog();
    /** A window of one colour, below the root or in another. */
    const filled = (parent: number, width: number, height: number, colour: number) => {
      const id = connection.newResourceId();
      const body = Buffer.alloc(32);
      body.writeUInt32LE(id, 0);
      body.writeUInt32LE(parent, 4);
      body.writeUInt16LE(width, 12);
      body.writeUInt16LE(height, 14);
      body.writeUInt16LE(1, 18);
      // CWBackPixel (0x2).
      body.writeUInt32LE(0x2, 24);
      body.writeUInt32LE(colour, 28);
      connection.send(OPCODE.createWindow, 0, body);
      const map = Buffer.alloc(4);
      map.writeUInt32LE(id, 0);
      connection.send(8, 0, map);
      return id;
    };
    try {
      const { root } = connection.setup;
      const looks = async (window: number) => {
        await connection.sync();
        const windows = new WindowFocus(started.display.name, log, window);
        // Nothing is said of a display that is not watched.
        expect(await windows.greyed()).toBe(false);
        await windows.watch();
        const greyed = await windows.greyed();
        windows.end();
        return greyed;
      };
      // The colours of Firefox's bar of tabs, as it is and under a message.
      expect(await looks(filled(root, 640, 480, 0xf4f5f6))).toBe(false);
      expect(await looks(filled(root, 640, 480, 0x7a7a7b))).toBe(true);
      // Dark, with something written on it, as it is and under a message.
      for (const [bar, text, greyed] of [
        [0x1c1b22, 0xfbfbfe, false],
        [0x0e0d11, 0x7d7d7f, true],
      ] as const) {
        const dark = filled(root, 640, 480, bar);
        filled(dark, 20, 10, text);
        expect(await looks(dark)).toBe(greyed);
      }
      // Nothing drawn yet, a window lower than the bar, and one that went.
      expect(await looks(filled(root, 640, 480, 0))).toBe(false);
      expect(await looks(filled(root, 640, 8, 0x7a7a7b))).toBe(true);
      expect(await looks(connection.newResourceId())).toBe(false);
    } finally {
      connection.close();
      await started.display.stop();
      pool.release(started.number);
    }
  });

  it('says once that it cannot watch, or watches no more, and fails nothing (F282)', async () => {
    const nowhere = warnedLog();
    await new WindowFocus(':4321', nowhere.log).watch(100);
    expect(nowhere.warned).toEqual(['the windows of the display could not be watched']);
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const { warned, log } = warnedLog();
    const windows = new WindowFocus(started.display.name, log);
    await windows.watch();
    await started.display.stop();
    pool.release(started.number);
    await vi.waitFor(() => {
      expect(warned).toEqual(['the windows of the display are watched no more']);
    });
    windows.end();
    expect(warned).toHaveLength(1);
  });

  it('never fails what it serves: no display, no window shown, a display that stops answering (F271)', async () => {
    // No display at all.
    const gone = warnedLog();
    const nowhere = new WindowFocus(':4321', gone.log);
    expect(await nowhere.activate(100)).toBeNull();
    expect(await nowhere.shown(100)).toBeNull();
    await nowhere.adopt([], 100);
    expect(gone.warned).toHaveLength(3);
    // A display with nothing shown.
    const started = await pool.start({ width: 800, height: 600, depth: 24 }, { layout: 'de' });
    const empty = warnedLog();
    expect(await new WindowFocus(started.display.name, empty.log).activate(0)).toBeNull();
    expect(empty.warned).toEqual(['no window was shown to give the keyboard focus']);
    // A display that answers the connection, then nothing: each call ends in its time.
    const number = pool.acquire();
    const listening = net.createServer((client) => {
      const server = net.createConnection(socketPathOf(started.display.name));
      let answered = false;
      client.on('data', (chunk) => server.write(chunk));
      server.on('data', (chunk) => {
        // The answer to the setup, and nothing after it.
        if (!answered) {
          answered = true;
          client.write(chunk);
        }
      });
      client.on('close', () => server.destroy());
      server.on('error', () => client.destroy());
    });
    await new Promise<void>((resolve) =>
      listening.listen(socketPathOf(`:${String(number)}`), resolve),
    );
    try {
      const stuck = warnedLog();
      const windows = new WindowFocus(`:${String(number)}`, stuck.log, 7);
      const began = Date.now();
      expect(await windows.activate(300)).toBeNull();
      expect(await windows.shown(300)).toBeNull();
      await windows.adopt([], 300);
      await windows.watch(300);
      expect(Date.now() - began).toBeLessThan(2000);
      expect(stuck.warned).toHaveLength(4);
      expect(windows.current).toBe(7);
    } finally {
      await new Promise((resolve) => listening.close(resolve));
      pool.release(number);
      await started.display.stop();
      pool.release(started.number);
    }
  });
});
