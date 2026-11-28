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
import { readFileSync, mkdirSync } from 'node:fs';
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

const rsvg = findRasterizer();
// librsvg scales by viewBox, so one source file serves every size.
readFileSync(SVG, 'utf8');
mkdirSync(OUT_DIR, { recursive: true });

for (const size of SIZES) {
  const out = join(OUT_DIR, `icon-${size}.png`);
  execFileSync(rsvg, ['-w', String(size), '-h', String(size), '-o', out, SVG], {
    stdio: 'inherit',
  });
  console.log(`wrote ${out.replace(FRONTEND + '/', '')}`);
}
