import { buildOpenApiDocument, findDialectViolations, serializeOpenApi } from './openapi.js';

/** What the command line needs from the outside world; tests pass fakes. */
export interface CliIo {
  /** Reads a text file; `null` when it does not exist. */
  read(path: string): string | null;
  write(path: string, text: string): void;
  out(line: string): void;
  err(line: string): void;
}

const USAGE = [
  'usage: contract <command>',
  '  emit <file>    write the OpenAPI document',
  '  check <file>   fail unless <file> is what the schemas emit',
].join('\n');

/**
 * Runs one contract command and returns the process exit code.
 *
 * `emit` and `check` first make sure the document stays inside the dialect
 * the Rust generator reads, so a schema it would not understand fails here,
 * next to the schema, and not later in a Rust build.
 */
export function runCli(argv: readonly string[], io: CliIo): number {
  const [command, file] = argv;
  if ((command === 'emit' || command === 'check') && file !== undefined) {
    const document = buildOpenApiDocument();
    const violations = findDialectViolations(document);
    if (violations.length > 0) {
      io.err('the contract schemas leave the dialect the Rust generator reads:');
      for (const violation of violations) {
        io.err(`  ${violation}`);
      }
      return 1;
    }
    const text = serializeOpenApi(document);
    if (command === 'emit') {
      io.write(file, text);
      io.out(`wrote ${file}`);
      return 0;
    }
    if (io.read(file) === text) {
      io.out(`${file} matches the schemas`);
      return 0;
    }
    io.err(`${file} is not what the zod schemas emit. Run \`just openapi\` and commit the result.`);
    return 1;
  }
  io.err(USAGE);
  return 2;
}
