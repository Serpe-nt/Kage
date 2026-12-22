// The YAML parser of the gate scripts' tests. scripts/ is no package of its
// own: the parser is a development dependency of tests/api-client, pinned
// and locked there, which `just setup-node` installs.
import { createRequire } from 'node:module';

const { parseDocument } = createRequire(new URL('../tests/api-client/package.json', import.meta.url))(
  'yaml',
);

/**
 * Parses one YAML document, and throws on anything a strict reader would
 * refuse (a key given twice first of all). GitHub reads issue forms with
 * YAML 1.1, where a bare `No` is a boolean: pass `{ version: '1.1' }`.
 */
export function parseYaml(text, options = {}) {
  const document = parseDocument(text, options);
  if (document.errors.length > 0) throw document.errors[0];
  return document.toJS();
}
