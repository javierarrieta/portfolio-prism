// Regenerate the PWA manifest icons from public/logo.svg.
//
//   npm run icons:pwa
//
// The PNGs are committed, so `npm run build` and the Docker image need none of what this
// script touches. It exists because the alternative -- rasterising at build time -- would
// put an SVG renderer inside the builder stage for two files.
//
// Needs `rsvg-convert` (librsvg). It is not on PATH by default here; on NixOS run:
//
//   nix-shell -p librsvg --run 'npm run icons:pwa'
//
// or point $RSVG at a binary. librsvg rather than a headless browser because it is the
// actual SVG renderer -- the gradient in logo.svg is the thing being rasterised, and a
// screenshot of a page adds a viewport, a font stack, and a compositor to a job that has
// none of those.
//
// The output is transparent-background on purpose: the logo is a triangle, and baking a
// background into it puts a coloured square behind it on any launcher that does not mask.
// `background_color` in the manifest is what paints behind it on the ones that do.

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const FRONTEND = resolve(import.meta.dirname, '..');
const SVG = join(FRONTEND, 'public', 'logo.svg');
const OUT_DIR = join(FRONTEND, 'public', 'icons');
// Must match the `sizes` the manifest declares; PwaManifest.test.ts checks the committed
// PNGs against the manifest, so a size added here and not there fails the suite.
const SIZES = [192, 512];

function findRasterizer() {
  const fromEnv = process.env.RSVG;
  if (fromEnv) return fromEnv;
  try {
    return execFileSync('sh', ['-c', 'command -v rsvg-convert'], { encoding: 'utf8' }).trim();
  } catch {
    throw new Error(
      'rsvg-convert not found. Run inside: nix-shell -p librsvg --run \'npm run icons:pwa\' (or set RSVG=/path/to/rsvg-convert)',
    );
  }
}

// Source checks run before `findRasterizer()`, so a bad `logo.svg` says so whether or not
// librsvg happens to be on PATH right now.
if (!existsSync(SVG)) throw new Error(`no such source: ${SVG}`);

// librsvg scales by viewBox, so one source file serves every size -- and it stretches to
// exactly `-w` x `-h` unless told to keep the aspect ratio. A non-square viewBox would
// therefore ship squashed icons that still match the `sizes` the manifest names, which is
// the one thing PwaManifest.test.ts checks, so the test could not catch it. Check the source
// instead: `viewBox="min-x min-y width height"`.
const viewBox = readFileSync(SVG, 'utf8').match(/viewBox="([^"]+)"/);
if (!viewBox) throw new Error(`${SVG} has no viewBox to scale by`);
const [vbWidth, vbHeight] = viewBox[1].trim().split(/\s+/).slice(2).map(Number);
if (!Number.isFinite(vbWidth) || !Number.isFinite(vbHeight)) {
  throw new Error(`${SVG} has an unparseable viewBox: "${viewBox[1]}"`);
}
if (vbWidth !== vbHeight) {
  throw new Error(
    `${SVG} viewBox is ${vbWidth}x${vbHeight}; rsvg-convert -w -h would squash it into a square icon`,
  );
}

const rsvg = findRasterizer();
mkdirSync(OUT_DIR, { recursive: true });

for (const size of SIZES) {
  const out = join(OUT_DIR, `icon-${size}.png`);
  execFileSync(rsvg, ['-w', String(size), '-h', String(size), '-o', out, SVG], {
    stdio: 'inherit',
  });
  console.log(`wrote ${out.replace(FRONTEND + '/', '')}`);
}
