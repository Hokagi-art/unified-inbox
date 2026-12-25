// The relay's QR is the app's QR.
//
// The app draws the pairing screen with the Rust `qrcode` crate at error correction level M. The
// relay renders the same payload from a wasm module built from a crate that uses that same library.
// Sharing a library is not the same as agreeing, so this compares the output module for module
// against a fixture produced by the app's own code path (`qr-wasm/examples/modules.rs`), which is
// what a phone's scanner would see.
//
// If these ever disagree, the relay's route must not ship: a QR that is nearly right does not scan.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..');

/** The module matrix the app's encoder produces, one row of 0s and 1s per line. */
const fixtures = readFileSync(join(here, 'fixtures', 'qr-modules.jsonl'), 'utf8')
  .trim()
  .split('\n')
  .map((line) => JSON.parse(line));

/** Load the wasm and render one payload through it, returning the SVG text. */
async function renderWithWasm(payload) {
  const bytes = readFileSync(join(root, 'src', 'qr_module.wasm'));
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const { alloc, dealloc, render_svg, memory } = instance.exports;
  const encoded = new TextEncoder().encode(payload);
  const pointer = alloc(encoded.length);
  new Uint8Array(memory.buffer, pointer, encoded.length).set(encoded);
  const packed = render_svg(pointer, encoded.length);
  dealloc(pointer, encoded.length);
  const outPointer = Number(packed >> 32n);
  const outLength = Number(packed & 0xffffffffn);
  const text = new TextDecoder().decode(new Uint8Array(memory.buffer, outPointer, outLength));
  return text;
}

/** The dark modules the SVG draws, as a set of "x,y" positions, offset by the quiet zone. */
function modulesFromSvg(svg) {
  const quiet = 4;
  const positions = new Set();
  for (const match of svg.matchAll(/M(\d+) (\d+)h1v1h-1z/g)) {
    positions.add(`${Number(match[1]) - quiet},${Number(match[2]) - quiet}`);
  }
  const side = Number(svg.match(/viewBox="0 0 (\d+) \d+"/)[1]) - quiet * 2;
  return { side, positions };
}

for (const fixture of fixtures) {
  test(`the relay's QR is the app's QR for a ${fixture.payload.length} character payload`, async () => {
    const svg = await renderWithWasm(fixture.payload);
    assert.ok(!svg.startsWith('error:'), `the wasm refused the payload: ${svg}`);
    const { side, positions } = modulesFromSvg(svg);
    assert.equal(side, fixture.width, 'the relay drew a different number of modules across');

    const drawn = fixture.rows.flatMap((row, y) =>
      [...row].map((cell, x) => (cell === '1' ? `${x},${y}` : null)).filter(Boolean)
    );
    assert.equal(positions.size, drawn.length, 'a different number of dark modules');
    const missing = drawn.filter((cell) => !positions.has(cell));
    const extra = [...positions].filter((cell) => !drawn.includes(cell));
    assert.deepEqual(missing, [], 'modules the app draws and the relay does not');
    assert.deepEqual(extra, [], 'modules the relay draws and the app does not');
  });
}

test('a payload too long for a QR is an error, not a broken image', async () => {
  const svg = await renderWithWasm('x'.repeat(5000));
  assert.ok(svg.startsWith('error:'), 'an absurd payload must come back as an error');
});
