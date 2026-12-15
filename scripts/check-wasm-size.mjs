import { statSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const LIMIT = 8388608;
export const DEFAULT_FILES = ['bin/playwright-cli.wasm', 'bin/curlwright.wasm'];

const HELP = `Usage: node scripts/check-wasm-size.mjs [file ...]

Checks that each WASI image is at most ${LIMIT} bytes (8 MiB), the largest WASI CLI
image the slicc kernel accepts. Without files it checks ${DEFAULT_FILES.join(' and ')}.
It prints each file's size and its headroom under the limit, and exits 1 if any file
is missing or larger than ${LIMIT} bytes, so npm publish and CI stop before the
package ships an image the kernel would refuse.
`;

export function check(files) {
  const lines = [];
  let ok = true;
  for (const file of files) {
    let size;
    try {
      size = statSync(file).size;
    } catch {
      lines.push(`wasm-size: ${file} is missing`);
      ok = false;
      continue;
    }
    if (size > LIMIT) {
      lines.push(
        `wasm-size: ${file} is ${size} bytes, ${size - LIMIT} over the ${LIMIT} byte limit`
      );
      ok = false;
    } else {
      lines.push(
        `wasm-size: ${file} is ${size} bytes, ${LIMIT - size} under the ${LIMIT} byte limit`
      );
    }
  }
  return { ok, lines };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  if (args.includes('--help') || args.includes('-h')) {
    process.stdout.write(HELP);
    process.exit(0);
  }
  const { ok, lines } = check(args.length > 0 ? args : DEFAULT_FILES);
  for (const line of lines) (ok ? console.log : console.error)(line);
  process.exit(ok ? 0 : 1);
}
