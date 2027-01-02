#!/usr/bin/env node
'use strict';
/*
 * Validate the repository-maintained online model catalog manifest (models.json).
 * The desktop app enforces the same schema and safety bounds when pulling the
 * manifest at startup (GitHub raw first, CNB raw fallback).
 *
 * Usage: node scripts/validate-models-manifest.cjs [path-to-models.json]
 */
const fs = require('fs');
const path = require('path');

const MAX_BYTES = 512 * 1024;
const MAX_MODELS = 300;
const SCHEMA = 1;
const REQUIRED_CORE_IDS = ['qwen3vl_int4', 'video_vae_int8', 'audio_vae_fp32', 'image_vae_2d'];
const CATEGORIES = new Set([
  'diffusion_models', 'text_encoders', 'vae', 'vae_approx', 'loras',
  'upscale_models', 'latent_upscale_models', 'model_patches', 'controlnet', 'dials',
]);
const KNOWN_FIELDS = new Set([
  'id', 'name', 'category', 'filename', 'alt_filenames', 'size_gb', 'group',
  'precision', 'role', 'badge', 'desc', 'ms_repo', 'ms_path', 'hf_repo', 'hf_path',
]);

function isPlainObject(v) {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function hasControlChars(s) {
  return /[\u0000-\u001f\u007f]/.test(s);
}

function hasHtmlMeta(s) {
  return /[<>"'&`]/.test(s);
}

function isSafeFilename(v) {
  return typeof v === 'string' && v.length > 0 && v.length <= 200
    && v.endsWith('.safetensors') && /^[A-Za-z0-9._-]+$/.test(v)
    && !v.includes('..') && v !== '.';
}

function isSafeRelPath(v) {
  if (typeof v !== 'string' || v.length === 0 || v.length > 300) return false;
  if (v.startsWith('/') || v.includes('\\') || /[?#\u0000-\u001f\u007f]/.test(v)) return false;
  return v.split('/').every(seg => seg.length > 0 && seg !== '.' && seg !== '..' && /^[A-Za-z0-9._-]+$/.test(seg));
}

function isRepoSlug(v) {
  if (typeof v !== 'string' || v.includes('..')) return false;
  return /^[A-Za-z0-9][A-Za-z0-9_.-]{0,99}\/[A-Za-z0-9][A-Za-z0-9_.-]{0,99}$/.test(v);
}

function validateManifest(manifest) {
  const errors = [];
  if (!isPlainObject(manifest)) return ['manifest root must be a JSON object'];
  const topKeys = Object.keys(manifest);
  for (const k of topKeys) {
    if (!['schema', 'version', 'updated_at', 'models'].includes(k)) errors.push(`unknown top-level field: ${k}`);
  }
  if (manifest.schema !== SCHEMA) errors.push(`schema must be ${SCHEMA}`);
  for (const k of ['version', 'updated_at']) {
    if (typeof manifest[k] !== 'string' || !manifest[k].trim() || manifest[k].length > 64 || hasControlChars(manifest[k])) {
      errors.push(`${k} must be a non-empty string (<=64 chars)`);
    }
  }
  if (!Array.isArray(manifest.models)) {
    errors.push('models must be an array');
    return errors;
  }
  if (manifest.models.length === 0 || manifest.models.length > MAX_MODELS) {
    errors.push(`models must contain 1..${MAX_MODELS} entries`);
  }
  const seen = new Set();
  manifest.models.forEach((m, i) => {
    const tag = `models[${i}]`;
    if (!isPlainObject(m)) { errors.push(`${tag} must be an object`); return; }
    const id = typeof m.id === 'string' ? m.id : '';
    const who = id ? `${tag} (${id})` : tag;
    if (!/^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$/.test(id)) errors.push(`${who}: invalid id`);
    else if (seen.has(id)) errors.push(`${who}: duplicate id`);
    else seen.add(id);

    if (typeof m.name !== 'string' || !m.name.trim() || m.name.length > 200 || hasControlChars(m.name) || hasHtmlMeta(m.name)) {
      errors.push(`${who}: invalid name`);
    }
    if (!CATEGORIES.has(m.category)) errors.push(`${who}: invalid category`);
    if (!isSafeFilename(m.filename)) errors.push(`${who}: invalid filename`);
    if (m.alt_filenames !== undefined) {
      if (!Array.isArray(m.alt_filenames) || m.alt_filenames.length > 20) errors.push(`${who}: invalid alt_filenames`);
      else m.alt_filenames.forEach((a, ai) => { if (!isSafeFilename(a)) errors.push(`${who}: invalid alt_filenames[${ai}]`); });
    }
    if (typeof m.size_gb !== 'number' || !Number.isFinite(m.size_gb) || m.size_gb < 0 || m.size_gb > 1000) {
      errors.push(`${who}: invalid size_gb`);
    }
    for (const k of ['group', 'precision', 'role', 'badge']) {
      if (m[k] !== undefined && (typeof m[k] !== 'string' || m[k].length > 64 || hasControlChars(m[k]) || hasHtmlMeta(m[k]))) {
        errors.push(`${who}: invalid ${k}`);
      }
    }
    if (m.desc !== undefined && (typeof m.desc !== 'string' || m.desc.length > 500 || hasControlChars(m.desc) || hasHtmlMeta(m.desc))) {
      errors.push(`${who}: invalid desc`);
    }
    for (const [repoKey, pathKey] of [['ms_repo', 'ms_path'], ['hf_repo', 'hf_path']]) {
      const hasRepo = m[repoKey] != null;
      const hasPath = m[pathKey] != null;
      if (hasRepo !== hasPath) errors.push(`${who}: ${repoKey}/${pathKey} must be provided together`);
      if (hasRepo && !isRepoSlug(m[repoKey])) errors.push(`${who}: invalid ${repoKey}`);
      if (hasPath && !isSafeRelPath(m[pathKey])) errors.push(`${who}: invalid ${pathKey}`);
    }
    const extras = Object.keys(m).filter(k => !KNOWN_FIELDS.has(k));
    extras.forEach(k => {
      const v = m[k];
      let ok = false;
      if (k === 'is_unpruned') ok = typeof v === 'boolean';
      else if (k === 'scale_factor') ok = Number.isInteger(v) && v >= 1 && v <= 16;
      else if (k === 'variant' || k === 'upscaler_family') ok = typeof v === 'string' && /^[A-Za-z0-9._-]{1,64}$/.test(v);
      if (!ok) errors.push(`${who}: unsupported extra field ${k}`);
    });
  });
  for (const core of REQUIRED_CORE_IDS) {
    if (!seen.has(core)) errors.push(`missing required core model id: ${core}`);
  }
  return errors;
}

function main() {
  const file = path.resolve(process.argv[2] || path.join(__dirname, '..', 'models.json'));
  const buf = fs.readFileSync(file);
  if (buf.length > MAX_BYTES) {
    console.error(`FAIL ${file}: size ${buf.length} exceeds ${MAX_BYTES} bytes`);
    process.exit(1);
  }
  let manifest;
  try {
    manifest = JSON.parse(buf.toString('utf8').replace(/^\uFEFF/, ''));
  } catch (e) {
    console.error(`FAIL ${file}: invalid JSON: ${e.message}`);
    process.exit(1);
  }
  const errors = validateManifest(manifest);
  if (errors.length) {
    console.error(`FAIL ${file}: ${errors.length} error(s)`);
    for (const e of errors.slice(0, 30)) console.error(' - ' + e);
    process.exit(1);
  }
  console.log(`ok - ${path.basename(file)} schema=${manifest.schema} version=${manifest.version} models=${manifest.models.length} bytes=${buf.length}`);
}

if (require.main === module) main();
module.exports = { validateManifest, MAX_BYTES, SCHEMA };