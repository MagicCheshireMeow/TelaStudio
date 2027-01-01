#!/usr/bin/env node
'use strict';
/*
 * Regression tests for shell titlebar layout rules.
 *
 * Instrument Desk hides the brand version pill at <=1100px. The bezel's flexible
 * drag spacer must stay laid out (and the window buttons must remain anchored to
 * the trailing edge) so minimize/maximize/close never jump next to the brand at
 * common 200% DPI viewport widths.
 */
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const { minifyCss } = require('./minify-frontend.cjs');

let passed = 0;
function test(name, fn) {
  fn();
  passed++;
  console.log('ok - ' + name);
}

const cssPath = path.join(__dirname, '..', 'studio', 'static', 'shells', 'instrument-desk', 'shell.css');
const cssSrc = fs.readFileSync(cssPath, 'utf8');

function ruleBody(src, selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(escaped + '\\s*\\{([^}]*)\\}');
  const m = re.exec(src);
  assert(m, 'missing rule: ' + selector);
  return m[1];
}

test('instrument-desk window buttons are pinned to the trailing edge', () => {
  const body = ruleBody(cssSrc, 'html[data-skin="instrument-desk"] .winbtns');
  assert(/margin-left\s*:\s*auto/.test(body), body);
  assert(/flex\s*:\s*none/.test(body), body);
});

test('compact bezel keeps a flexible drag spacer next to the window buttons', () => {
  const mediaStart = cssSrc.indexOf('@media (max-width: 1100px)');
  assert(mediaStart >= 0, 'missing max-width:1100px media query');
  const nextMedia = cssSrc.indexOf('@media', mediaStart + 10);
  const compact = cssSrc.slice(mediaStart, nextMedia < 0 ? undefined : nextMedia);
  const hideBlock = compact.match(/\.brand-ver[^{]*\{[^}]*\}/g) || [];
  assert(hideBlock.length > 0, 'expected compact brand-ver rule');
  assert(!hideBlock.some((b) => b.includes('bezel-mid')), 'compact bezel must not hide .bezel-mid');
  assert(!/\.bezel-mid\s*\{[^}]*display\s*:\s*none/.test(compact), 'compact bezel must keep .bezel-mid laid out');
  const midBody = ruleBody(cssSrc, 'html[data-skin="instrument-desk"] .bezel-mid');
  assert(/flex\s*:\s*1\s+1\s+auto/.test(midBody), midBody);
});

test('minified shell CSS preserves the trailing-edge titlebar layout rules', () => {
  const min = minifyCss(cssSrc);
  assert(/html\[data-skin="instrument-desk"\] \.winbtns\{[^}]*margin-left:auto/.test(min));
  assert(/\.brand-ver\{display:none;\}/.test(min));
  assert(!/\.brand-ver,html\[data-skin="instrument-desk"\] \.bezel-mid\{/.test(min));
});

test('recent gallery header wraps buttons instead of squeezing the title vertically', () => {
  const sharedPath = path.join(__dirname, '..', 'studio', 'static', 'core', 'shared.css');
  const sharedSrc = fs.readFileSync(sharedPath, 'utf8');
  const tplPath = path.join(__dirname, '..', 'studio', 'static', 'core', 'fragments', 'stage-template.html');
  const tplSrc = fs.readFileSync(tplPath, 'utf8');
  assert(/<div class="lbl gal-head"/.test(tplSrc), 'stage template missing gal-head class');
  assert(/<div class="gal-actions"/.test(tplSrc), 'stage template missing gal-actions class');
  const head = ruleBody(sharedSrc, '.lbl.gal-head');
  assert(/flex-wrap\s*:\s*wrap/.test(head), head);
  const title = ruleBody(sharedSrc, '.lbl.gal-head > #galTitle');
  assert(/flex\s*:\s*1\s+1\s+max-content/.test(title), title);
  assert(/min-width\s*:\s*0/.test(title), title);
  const actions = ruleBody(sharedSrc, '.lbl.gal-head > .gal-actions');
  assert(/flex-wrap\s*:\s*wrap/.test(actions), actions);
  const min = minifyCss(sharedSrc);
  assert(/\.lbl\.gal-head\{flex-wrap:wrap;/.test(min));
});
console.log(`\n${passed} passed`);