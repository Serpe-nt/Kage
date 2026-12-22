// The issue forms are valid by GitHub's rules for them (F78): GitHub shows a
// broken form as plain text or not at all, and says so to nobody but the
// person who opens an issue. GitHub publishes the rules as documentation and
// not as a schema a program can read; they are written down here from
//   docs.github.com/en/communities/using-templates-to-encourage-useful-issues-and-pull-requests/
//     syntax-for-issue-forms, syntax-for-githubs-form-schema,
//     common-validation-errors-when-creating-issue-forms
// as of 2026-12-22. Not checked: whether `render` names a language GitHub
// knows, and the whole list of words it forbids in a label (it names one).
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { parseYaml } from './yaml.mjs';

const directory = new URL('../.github/ISSUE_TEMPLATE/', import.meta.url);
const read = (name) => readFileSync(new URL(name, directory), 'utf8');

const text = (value) => typeof value === 'string' && value.trim() !== '';
const flag = (value) => typeof value === 'boolean';
const index = (value) => Number.isInteger(value) && value >= 0;
const texts = (value) => text(value) || (Array.isArray(value) && value.length > 0 && value.every(text));

/** The keys of each element's `attributes` and `validations`; `!` marks one that must be there. */
const FIELD = { 'label!': text, description: text, placeholder: text, value: text };
const LENGTH = { required: flag, min_length: index };
const ELEMENTS = {
  markdown: { attributes: { 'value!': text } },
  textarea: { attributes: { ...FIELD, render: text }, validations: LENGTH },
  input: { attributes: FIELD, validations: LENGTH },
  dropdown: {
    attributes: { 'label!': text, description: text, multiple: flag, 'options!': Array.isArray, default: index },
    validations: { required: flag },
  },
  checkboxes: {
    attributes: { 'label!': text, description: text, 'options!': Array.isArray },
    validations: { required: flag },
  },
  upload: { attributes: { 'label!': text, description: text }, validations: { required: flag, accept: text } },
};
const FORM = {
  'name!': text,
  'description!': text,
  'body!': (value) => Array.isArray(value) && value.length > 0,
  assignees: texts,
  labels: texts,
  title: text,
  type: text,
  projects: texts,
};
const LINK = { 'name!': text, 'about!': text, 'url!': (value) => text(value) && /^https?:\/\//.test(value) };

/** What is wrong with the keys of `value` and the kinds of what they hold. */
function wrongKeys(at, value, keys) {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return [`${at} is no map`];
  const allowed = new Map(Object.entries(keys).map(([key, kind]) => [key.replace('!', ''), kind]));
  return [
    ...Object.keys(keys)
      .filter((key) => key.endsWith('!') && !(key.slice(0, -1) in value))
      .map((key) => `${at}: ${key.slice(0, -1)} is missing`),
    ...Object.entries(value).flatMap(([key, held]) => {
      if (!allowed.has(key)) return [`${at}: ${key} is not a permitted key`];
      return allowed.get(key)(held) ? [] : [`${at}: ${key} may not be ${JSON.stringify(held)}`];
    }),
  ];
}

const repeated = (values) => [...new Set(values.filter((value, at) => values.indexOf(value) !== at))];
/** As Rails' `parameterize`, which GitHub makes a field's reference with. */
const reference = (label) => label.toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '');

function wrongOptions(at, { type, attributes }) {
  const { options } = attributes ?? {};
  if (!Array.isArray(options)) return [];
  if (options.length === 0) return [`${at}: options is empty`];
  if (type === 'checkboxes') {
    return options.flatMap((option, place) =>
      wrongKeys(`${at}.options[${place}]`, option, { 'label!': text, required: flag }),
    );
  }
  return [
    ...options.filter((option) => !text(option)).map((option) => `${at}: the option ${JSON.stringify(option)} is no text; quote it`),
    ...options.filter((option) => /^none$/i.test(option)).map(() => `${at}: the option None is reserved`),
    ...('default' in attributes
      ? options.filter((option) => /^n\/a$/i.test(option)).map(() => `${at}: the option n/a beside a default`)
      : []),
    ...repeated(options).map((option) => `${at}: the option ${JSON.stringify(option)} is there twice`),
    ...((attributes.default ?? 0) < options.length ? [] : [`${at}: default names no option`]),
  ];
}

/** Everything that is wrong with an issue form, by GitHub's rules. */
function wrongForm(source) {
  // YAML 1.1, as GitHub reads it: a bare Yes, No, On or Off is a boolean.
  const form = parseYaml(source, { version: '1.1' });
  const problems = wrongKeys('the form', form, FORM);
  const body = Array.isArray(form?.body) ? form.body : [];
  body.forEach((element, place) => {
    const at = `body[${place}]`;
    const kind = ELEMENTS[element?.type];
    if (kind === undefined) {
      problems.push(`${at}: ${JSON.stringify(element?.type)} is no type of an element`);
      return;
    }
    const { type, id, attributes, validations, ...others } = element;
    problems.push(
      ...Object.keys(others).map((key) => `${at}: ${key} is not a permitted key`),
      ...wrongKeys(`${at}.attributes`, attributes ?? {}, kind.attributes),
      ...(validations === undefined ? [] : wrongKeys(`${at}.validations`, validations, kind.validations ?? {})),
      ...wrongOptions(at, element),
    );
    if (id !== undefined && (type === 'markdown' || !/^[\w-]+$/.test(String(id)))) {
      problems.push(`${at}: the id ${JSON.stringify(id)} is not one`);
    }
    if (/password/i.test(attributes?.label ?? '')) problems.push(`${at}: the label holds a forbidden word`);
  });
  const fields = body.filter((element) => element?.type !== 'markdown');
  if (body.length > 0 && fields.length === 0) problems.push('the body asks nothing');
  // A field's reference is its id, else its label; a checkbox has a label only.
  const boxes = fields
    .filter((element) => element?.type === 'checkboxes')
    .flatMap((element) => element.attributes?.options ?? []);
  const references = [
    ...fields.map((element) => element?.id ?? reference(String(element?.attributes?.label ?? ''))),
    ...boxes.map((option) => reference(String(option?.label ?? ''))),
  ];
  return [...problems, ...repeated(references).map((name) => `two fields are called ${name}`)];
}

/** Everything that is wrong with the chooser's config.yml. */
function wrongConfig(source) {
  const config = parseYaml(source, { version: '1.1' });
  return [
    ...wrongKeys('config.yml', config, { blank_issues_enabled: flag, contact_links: Array.isArray }),
    ...(config.contact_links ?? []).flatMap((link, at) => wrongKeys(`contact_links[${at}]`, link, LINK)),
  ];
}

const forms = readdirSync(directory).filter((name) => name !== 'config.yml');

test('every issue form is one GitHub renders', () => {
  assert.deepEqual(forms.toSorted(), ['bug.yml', 'feature.yml', 'provider.yml']);
  for (const name of forms) assert.deepEqual(wrongForm(read(name)), [], name);
  assert.deepEqual(repeated(forms.map((name) => parseYaml(read(name)).name)), []);
  assert.deepEqual(wrongConfig(read('config.yml')), []);
});

test('what GitHub refuses is found', () => {
  const form = (body, head = 'name: A\ndescription: B\n') => `${head}body:\n${body}`;
  const input = (label, more = '') => `  - type: input\n${more}    attributes:\n      label: ${label}\n`;
  const dropdown = (options) => `  - type: dropdown\n    attributes:\n      label: L\n      options: ${options}\n`;
  assert.deepEqual(wrongForm(form(input('Fine'))), []);
  assert.deepEqual(wrongForm(form('  - type: upload\n    attributes:\n      label: L\n    validations:\n      accept: .txt\n')), []);
  for (const [source, said] of [
    [form(dropdown('[Yes, No, Maybe]')), /the option true is no text; quote it/],
    [form(dropdown('[a, a]')), /the option "a" is there twice/],
    [form(dropdown('[a, None]')), /None is reserved/],
    [form(dropdown('[a, n/a]\n      default: 0')), /n\/a beside a default/],
    [form(dropdown('[]')), /options is empty/],
    [form(input('true')), /label may not be true/],
    [form(input('"  "')), /label may not be " {2}"/],
    [form(input('Name?') + input('Name???')), /two fields are called name/],
    [form(input('A', '    id: x\n') + input('B', '    id: x\n')), /two fields are called x/],
    [form(input('A', '    id: first name\n')), /the id "first name" is not one/],
    [form(input('Password')), /forbidden word/],
    [form(input('A', '    x: woof\n')), /x is not a permitted key/],
    [form('  - type: text\n    attributes:\n      label: A\n'), /"text" is no type/],
    [form('  - type: textarea\n'), /label is missing/],
    [form('  - type: markdown\n    attributes:\n      value: Hello\n'), /the body asks nothing/],
    [form(input('A'), 'name: A\n'), /description is missing/],
    [form(input('A'), 'name: A\ndescription: true\n'), /description may not be true/],
    [form(input('A'), 'name: A\ndescription: B\nhello: world\n'), /hello is not a permitted key/],
    ['name: A\ndescription: B\n', /body is missing/],
  ]) {
    assert.match(wrongForm(source).join('\n'), said, source);
  }
  assert.throws(() => wrongForm(form(input('A'), 'name: A\nname: B\ndescription: C\n')), /unique/);
  assert.match(wrongConfig('blank_issues_enabled: "no"\n').join(), /blank_issues_enabled/);
  assert.match(
    wrongConfig('contact_links:\n  - name: A\n    url: example.org\n    about: B\n').join(),
    /url may not be/,
  );
});
