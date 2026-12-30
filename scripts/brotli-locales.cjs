#!/usr/bin/env node
'use strict';
// 外挂语言文件 brotli 压缩（与 src-tauri/build.rs 参数对齐：quality=5, lgwin=22）。
// 输出：deliverables/locales/<locale>.json.br；同时清理旧明文 .json 副本。
const fs = require('fs');
const path = require('path');
const zlib = require('zlib');

const root = path.resolve(__dirname, '..');
const srcDir = path.join(root, 'studio', 'static', 'locales');
const dstDir = path.join(root, 'deliverables', 'locales');
const locales = ['en', 'zh-TW'];

fs.mkdirSync(dstDir, { recursive: true });
for (const locale of locales) {
  const src = path.join(srcDir, `${locale}.json`);
  if (!fs.existsSync(src)) throw new Error(`源字典缺失: ${src}`);
  const raw = fs.readFileSync(src);
  // 先 JSON.parse 校验真源合法性，避免把损坏字典压进交付物。
  JSON.parse(raw.toString('utf8'));
  const compressed = zlib.brotliCompressSync(raw, {
    params: {
      [zlib.constants.BROTLI_PARAM_QUALITY]: 5,
      [zlib.constants.BROTLI_PARAM_LGWIN]: 22,
      [zlib.constants.BROTLI_PARAM_MODE]: zlib.constants.BROTLI_MODE_TEXT,
    },
  });
  const roundtrip = zlib.brotliDecompressSync(compressed);
  if (!roundtrip.equals(raw)) throw new Error(`${locale}.json.br 解压回读不一致`);
  const out = path.join(dstDir, `${locale}.json.br`);
  fs.writeFileSync(out, compressed);
  const legacy = path.join(dstDir, `${locale}.json`);
  if (fs.existsSync(legacy)) fs.unlinkSync(legacy);
  console.log(`  压缩 ${locale}.json -> ${locale}.json.br (${raw.length} B -> ${compressed.length} B, brotli q5)`);
}