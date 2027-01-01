#!/usr/bin/env node
'use strict';
/*
 * Regression tests for scripts/minify-frontend.cjs.
 * Guards the CSS descendant-combinator whitespace regression that broke the
 * shell layout (e.g. `html[data-skin="precision"] .titlebar` turned into a
 * compound selector), plus HTML/JS/SVG safety properties.
 */
const assert = require('assert');
const vm = require('vm');
const { minifyJs, minifyCss, minifyHtml, minifySvg } = require('./minify-frontend.cjs');

let passed = 0;
function test(name, fn) {
  fn();
  passed++;
  console.log('ok - ' + name);
}

test('CSS keeps descendant-combinator spaces before class/id/attribute/pseudo selectors', () => {
  const src = `
    /* header */
    html[data-skin="precision"] .titlebar { background: #14303f; }
    html[data-skin="precision"] #mainArea .card > .body { gap: 8px; }
    .a .b, .c .d { color: red; }
    .a :hover { color: blue; }
    .a::before { content: "x .y"; }
    .calc { width: calc(100% - 10px); }
    @media (max-width: 680px) { .pkg-grid { grid-template-columns: 1fr; } }
  `;
  const out = minifyCss(src);
  assert(out.includes('html[data-skin="precision"] .titlebar{'), out);
  assert(out.includes('html[data-skin="precision"] #mainArea .card>.body{'), out);
  assert(out.includes('.a .b,.c .d{'), out);
  assert(out.includes('.a :hover{'), out);
  assert(out.includes('.a::before{content:"x .y";}'), out);
  assert(out.includes('calc(100% - 10px)'), out);
  assert(out.includes('@media (max-width:680px){.pkg-grid{grid-template-columns:1fr;}}'), out);
});

test('CSS keeps spaces inside quoted strings and removes comments safely', () => {
  const out = minifyCss('.x { content: "a  b"; font-family: "Inter", sans-serif; /* c */ color: #fff; }');
  assert(out.includes('content:"a  b"'), out);
  assert(out.includes('font-family:"Inter",sans-serif'), out);
  assert(!out.includes('/*'), out);
});

test('JS minifier keeps division context after postfix ++/--', () => {
  const src = 'let x = a++ / b; // trailing comment\nlet s = "http://x";\nlet y = c-- / d; /* block */\nlet z = e+++f;';
  const out = minifyJs(src);
  new Function(out);
  assert(!out.includes('trailing comment'), out);
  assert(!out.includes('/* block */'), out);
  assert(out.includes('a++ / b'), out);
  assert(out.includes('c-- / d'), out);
});

test('CSS comments do not invent descendant combinators or merge adjacent tokens', () => {
  assert.strictEqual(minifyCss('.a/*c*/.b { color: red; }').trim(), '.a.b{color:red;}');
  assert.strictEqual(minifyCss('.a /*c*/ .b { color: red; }').trim(), '.a .b{color:red;}');
  assert.strictEqual(minifyCss('div/*c*/p { color: red; }').trim(), 'div p{color:red;}');
  assert.strictEqual(minifyCss('@media screen/*c*/and (min-width: 1px) { .x { color: red; } }').trim(), '@media screen and (min-width:1px){.x{color:red;}}');
});

test('HTML minification is idempotent after removing comments between text nodes', () => {
  const src = '<div>\n  <!-- c1 -->\n  <span>x</span>\n  <!-- c2 -->\n  <span>y</span>\n</div>';
  const once = minifyHtml(src);
  assert.strictEqual(once.trim(), '<div> <span>x</span> <span>y</span> </div>');
  assert.strictEqual(minifyHtml(once), once);
});

test('HTML preserves fragment markers and raw/preformatted content', () => {
  const src = `<!-- @fragment:logDock -->\n<div class="a" title="x > y">  hello   world  </div>\n<!-- drop me -->\n<pre>  keep\n  me  </pre>\n<div data-x='1'><span>a</span> <span>b</span></div>`;
  const out = minifyHtml(src);
  assert(out.startsWith('<!-- @fragment:logDock -->'), out);
  assert(out.includes('title="x > y"'), out);
  assert(out.includes('> hello world </div>'), out);
  assert(!out.includes('drop me'), out);
  assert(out.includes('<pre>  keep\n  me  </pre>'), out);
  assert(out.includes('<span>a</span> <span>b</span>'), out);
});

test('JS strips comments but preserves strings, regex, templates and line breaks', () => {
  const src = [
    '// line',
    'const a = "http://x/*not-comment*/";',
    '/* block',
    'comment */',
    'const r = /a\\/b/g;',
    'const t = `line1',
    "  line2 ${a /* inner */ + '}'}`;",
    'function f(){ return 1',
    '}',
    'globalThis.__out = { a, t, r: r.source, ret: f() };'
  ].join('\n');
  const out = minifyJs(src);
  assert(out.includes('"http://x/*not-comment*/"'), out);
  assert(out.includes('/a\\/b/g'), out);
  assert(out.includes('`line1\n  line2 ${a + \'}\'}`'), out);
  assert(!out.includes('/* block'), out);
  assert(!out.includes('// line'), out);
  const run = (code) => {
    const ctx = {};
    vm.createContext(ctx);
    vm.runInContext(code, ctx);
    return JSON.parse(JSON.stringify(ctx.__out));
  };
  const orig = run(src);
  const min = run(out);
  assert.deepStrictEqual(min, orig);
  assert.strictEqual(min.a, 'http://x/*not-comment*/');
  assert.strictEqual(min.t, 'line1\n  line2 http://x/*not-comment*/}');
  assert.strictEqual(min.ret, 1);
});

test('SVG path number compaction keeps shape syntax intact', () => {
  const out = minifySvg('<svg viewBox="0 0 10 10">  <!-- c -->  <path d="M 0 0 L 0.5 -0.5 Z" />  </svg>');
  assert(out.includes('M 0 0 L .5-.5 Z'), out);
  assert(!out.includes('<!--'), out);
});

console.log(`\n${passed} passed`);