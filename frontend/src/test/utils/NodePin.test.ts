import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, it, expect } from 'vitest';

/**
 * The Node the image builds on and the Node CI tests with are one version, not two that
 * happen to agree today.
 *
 * Issue #98 is the failure this prevents. `frontend/Dockerfile` built on `node:20-alpine`
 * and both CI jobs pinned 20, and the ONLY thing keeping those three numbers together was a
 * comment that named the version and explained why they had to match. The comment worked —
 * for a while. Then Node 20 went upstream EOL (2026-04-30) and nixpkgs deleted the package,
 * and the comment was still there, still reading as a deliberate choice, still holding CI on
 * an engine nobody can install any more. A comment that states a version cannot outlive the
 * version. A check that compares two files can.
 *
 * So the rule is now: the `FROM node:` major in the image and every `node-version` input in
 * the workflow are the same number, and the build fails when they are not. Bump the image
 * without bumping CI and this fails; bump CI without bumping the image and this fails.
 *
 * It deliberately does NOT also hold a table of end-of-life dates. That table would rot in
 * exactly the way the comment above rotted, and it would fail a build for a reason nobody can
 * check from the diff. EOL is a human decision with a human calendar; a mismatch between two
 * files in this repo is not, and this owns only the second thing.
 *
 * Same shape as `CurrencyLiteral.test.ts` and `DateFormat.test.ts`: a scan over repo files,
 * with the drift it exists to catch pinned as a fixture so the parsers cannot quietly stop
 * matching anything.
 */
const ROOT = resolve(__dirname, '../../../..');
const DOCKERFILE = resolve(ROOT, 'frontend/Dockerfile');
const WORKFLOW = resolve(ROOT, '.github/workflows/ci.yml');

/**
 * `FROM node:24-alpine AS builder` -> `'24'`.
 *
 * Anchored on `node:` and on the `builder` stage, because the runtime stage is nginx and
 * pinning it to a Node major would be nonsense. `[\w.-]*` swallows `-alpine` and a
 * `24.11.1-alpine` form alike, so the check is about the major and nothing else.
 */
const dockerfileMajor = (src: string): string | null =>
  /^FROM\s+node:(\d+)[\w.-]*\s+AS\s+builder\s*$/m.exec(src)?.[1] ?? null;

/**
 * Every `node-version` input in the workflow, with its line.
 *
 * Line-anchored and requiring a colon, so prose that merely names the input — the comment on
 * the first `Setup Node.js` step does exactly that — is not mistaken for a pin.
 */
const workflowPins = (src: string): { line: number; major: string }[] =>
  src
    .split('\n')
    .map((text, i) => ({ line: i + 1, text }))
    .flatMap(({ line, text }) => {
      const m = /^\s*node-version:\s*['"]?(\d+)/.exec(text);
      return m ? [{ line, major: m[1] }] : [];
    });

const docker = readFileSync(DOCKERFILE, 'utf8');
const workflow = readFileSync(WORKFLOW, 'utf8');
const image = dockerfileMajor(docker);
const pins = workflowPins(workflow);
const drift = pins.filter((p) => p.major !== image);

describe('the Node pin is one version, not two that happen to agree', () => {
  it('finds the pins it claims to find', () => {
    // Not vacuous. The pair below is the drift this file exists to catch — image on one
    // major, CI on another — stated as a fixture, so a regex that stopped matching anything
    // could not pass the suite by finding nothing.
    expect(dockerfileMajor('FROM node:24-alpine AS builder')).toBe('24');
    expect(dockerfileMajor('FROM node:24.11.1-alpine AS builder')).toBe('24');
    expect(dockerfileMajor('FROM nginx:1.27-alpine AS runtime')).toBeNull();
    expect(workflowPins("      node-version: '20'\n")).toEqual([{ line: 1, major: '20' }]);
    expect(workflowPins('node-version: 24\n')).toEqual([{ line: 1, major: '24' }]);
    expect(workflowPins('# takes the same inputs used here (`node-version`, `cache`)\n')).toEqual([]);
  });

  it('finds a Node builder stage in the image and a pin in CI', () => {
    // Both halves have to be present or the comparison below is two nulls agreeing.
    expect(image, `frontend/Dockerfile has no \`FROM node:<major> ... AS builder\``).not.toBeNull();
    expect(pins.length, `${WORKFLOW} has no \`node-version\` input to compare against`).toBeGreaterThan(0);
  });

  it('pins the same major in the image and in every CI job', () => {
    expect(
      drift,
      `frontend/Dockerfile builds on node:${image} but ${WORKFLOW} pins a different major.\n` +
        `Move them in one commit — CI that tests an engine the image does not ship tests nothing.\n\n` +
        drift.map((d) => `  ${WORKFLOW}:${d.line}  node-version: '${d.major}'`).join('\n'),
    ).toEqual([]);
  });
});
