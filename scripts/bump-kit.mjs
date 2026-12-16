#!/usr/bin/env node
// Rewrite bitefoundry-* git dependencies in app Cargo.toml files to BiteFoundry/bitefoundry-kit at <tag>.
// Usage: node scripts/bump-kit.mjs <tag> <app-dir>...

import fs from 'node:fs';
import path from 'node:path';

const KIT_URL = 'https://github.com/BiteFoundry/bitefoundry-kit';
const TAG_RE = /^v\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/;
const DEP_SECTION_RE = /^\[(?:[^\]]+\.)?(?:dev-|build-)?dependencies\]\s*(?:#.*)?$/;
const ANY_SECTION_RE = /^\[.+\]\s*(?:#.*)?$/;
const KIT_DEP_RE =
  /^(\s*)(bitefoundry-(?:runtime|auth|sqlite|serve|mcp|theme|tui-mouse|tui-chrome|html|media|tui-preview|pixel-ui))(\s*=\s*\{)([^}]*)(\}[^\n]*)$/;

function rewriteBody(body, tag) {
  let next = body.replace(/\bgit\s*=\s*"[^"]*"/, `git = "${KIT_URL}"`);
  if (/\b(?:rev|tag|branch)\s*=\s*"[^"]*"/.test(next)) {
    next = next.replace(/\b(?:rev|tag|branch)\s*=\s*"[^"]*"/, `tag = "${tag}"`);
  } else if (/\bgit\s*=\s*"[^"]*"/.test(next)) {
    next = next.replace(/(\bgit\s*=\s*"[^"]*")/, `$1, tag = "${tag}"`);
  }
  return next;
}

function bumpManifest(file, tag) {
  const original = fs.readFileSync(file, 'utf8');
  let inDeps = false;
  let updated = 0;
  const nextText = original
    .split('\n')
    .map((line) => {
      const trimmed = line.trim();
      if (ANY_SECTION_RE.test(trimmed)) {
        inDeps = DEP_SECTION_RE.test(trimmed);
        return line;
      }
      const match = inDeps ? line.match(KIT_DEP_RE) : null;
      if (!match) return line;
      const next = `${match[1]}${match[2]}${match[3]}${rewriteBody(match[4], tag)}${match[5]}`;
      if (next !== line) updated += 1;
      return next;
    })
    .join('\n');
  if (updated > 0) fs.writeFileSync(file, nextText);
  return updated;
}

const [tag, ...dirs] = process.argv.slice(2);
if (!tag || dirs.length === 0) {
  console.error('Usage: node scripts/bump-kit.mjs <tag> <app-dir>...');
  process.exit(1);
}
if (!TAG_RE.test(tag)) {
  console.error(`[bump-kit] invalid tag "${tag}" (expected vX.Y.Z)`);
  process.exit(1);
}

let files = 0;
let deps = 0;
for (const dir of dirs) {
  const manifest = path.join(dir, 'Cargo.toml');
  const count = bumpManifest(manifest, tag);
  console.log(`[bump-kit] ${manifest}: ${count} dep(s) updated`);
  if (count > 0) files += 1;
  deps += count;
}
console.log(`[bump-kit] ${deps} dep(s) updated across ${files}/${dirs.length} file(s) -> ${tag}`);
