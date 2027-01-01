/* Tela Studio shell runtime.
 * Loads shells/<skin>/{shell.html,shell.css,shell.js} + core/fragments/* via relative fetch(),
 * caches resources in memory, mounts the active shell and switches shells inside the same
 * WebView without reloading core/app-core.js or re-running TelaApp.init().
 *
 * API (window.TelaShell):
 *   ready                         Promise resolved after initial mount + TelaApp.init()
 *   current / renderedSkin        logical requested skin / actually mounted shell asset skin
 *   normalizeSkin(name)           product skins only (precision | instrument-desk), invalid -> precision
 *   mount(name)                   initial/idempotent mount entry (legacy)
 *   switch(name, opts)            Promise<resources>; opts: { persist?: true|false, fromSetUiSkin? }
 *                                 Product skins (precision/instrument-desk) default persist=true on
 *                                 success (writes tela.ui.skin); explicit {persist:false} suppresses.
 *                                 Non-product test skins never write tela.ui.skin (pass {persist:false}).
 *                                 rejects on load/stage/script/hook failure after rolling back
 *   setSkin / setSwitch           alias of switch
 *   preload(name)                 Promise<{ok:true,skin,cached}|{ok:false,skin,error}> (never rejects)
 *   captureUiState() / restoreUiState(snapshot)
 *                                 snapshot covers form values/select option lists/dynamic fields, class/
 *                                 hidden/aria/data UI state, exact open/details, scroll, focus, toast,
 *                                 and core-rendered DOM containers (log/banner/stage/rail/verTag/hwDock/...)
 *   onCleanup(fn)                 register shell-scope cleanup (reverse order on unmount, errors isolated)
 *   abortController / signal      per-mount AbortController for addEventListener({signal})
 *   cleanup()                     run current scope cleanups now (manual)
 *   whenIdle()                    Promise resolved (never rejected) when the latest switch finished
 *   extraSkins                    test-only registry; names must match ^[A-Za-z0-9_-]+$;
 *                                 also honours window.__TELA_SHELL_EXTRA_SKINS__
 *
 * Failure contract:
 *   - Every steady-state invariant keeps logical == rendered == html[data-skin] == TelaShell.current:
 *     a failed or rolled-back switch NEVER writes the failed target skin into data-skin / TelaShell.current.
 *   - Initial mount of a valid-but-missing target falls back to precision and adopts the ACTUALLY rendered
 *     shell (TelaShell.current = renderedSkin = html[data-skin] = precision, tela.ui.skin = precision so
 *     the next start does not repeat the failed load), and shows a readable status in #shellStatus.
 *   - Runtime switch failure (missing resource, fragment part missing, shell.js throw, hooks.onMount
 *     throw/reject) rolls back to the previous mounted shell DOM/CSS/hooks/listeners, preserves the UI
 *     snapshot, restores data-skin/current/controls to the rendered shell, keeps the previous valid
 *     tela.ui.skin value (a failed setUiSkin target is never persisted; first-run empty storage stays
 *     empty), and shows a readable error in #shellStatus.
 *     Rollback never re-executes the previous shell.js top-level; it only re-runs prev.hooks.onMount
 *     against a fresh cleanup scope (awaiting/isolating async results), then calls hooks.onRestored (if
 *     any) so controllers can resync shell-owned chrome after the snapshot restore. Successful switch
 *     clears status and lastError.
 *   - setUiSkin() keeps its synchronous contract (returns normalized skin, writes data-skin/storage/
 *     controls synchronously), but performSwitch() runs in a microtask before paint and restores
 *     html[data-skin] to the rendered shell while the target resources are fetched, so the old shell
 *     keeps its scoped CSS and scroll position until finalize() mounts the new shell (K1).
 *   - Shell controllers (shell.js) are classic IIFE scripts executed via indirect window.eval() (requires CSP
 *     script-src 'unsafe-eval', configured in src-tauri/tauri.conf.json); they must not depend on top-level let/const globals across scripts. window.TelaShellHooks
 *     is pre-seeded with { skin } and TelaShell cleanup/AbortController APIs are global.
 *   - Preload failures never reject / never change current shell / never touch status.
 * When the document already carries preloaded shell resources (jsdom test harness),
 * window.__TELA_SHELL_PRELOAD__ = { skin } + #shellRoot[data-preloaded-skin] is honoured for initial mount.
 */
(function () {
  'use strict';
  var DEFAULT_SKIN = 'precision';
  var VALID_SKINS = { precision: true, 'instrument-desk': true };
  var DEFAULT_INIT_TIMEOUT_MS = 5000;
  var IDLE_PRELOAD_DELAY_MS = 250;
  var SAFE_EXTRA_SKIN_RE = /^[A-Za-z0-9_-]+$/;
  var SNAP_DOM_IDS = [
    'logDock', 'taskBanner', 'begStageHost', 'proStageHost', 'proRail',
    'verTag', 'hwDock', 'bMatchTitle', 'bMatchSub',
  ];
  var cache = Object.create(null);
  var loading = Object.create(null);
  var fragmentCache = Object.create(null);
  var FRAGMENT_DIR = './core/fragments/';
  var currentScope = null;
  var initCalled = false;
  var initStarting = false;
  var currentSkin = null;      // logical requested skin
  var renderedSkin = null;     // shell asset skin actually mounted
  var currentResources = null;
  var mountedStyleEl = null;
  var lastMountContext = null;
  var currentBaseline = null;  // per-shell base class/style/aria/data captured after onMount, before restore
  var lastError = null;
  var opSeq = 0;
  var switchQueue = Promise.resolve();
  var idlePreloadScheduled = false;
  var pendingIdle = null;
  var initialPromise = null;
  var extraSkins = Object.create(null);

  function normalizeSkin(value) {
    return (typeof value === 'string' && VALID_SKINS[value] === true) ? value : DEFAULT_SKIN;
  }

  function isExtraSkin(name) {
    if (!name || typeof name !== 'string' || !SAFE_EXTRA_SKIN_RE.test(name)) return false;
    if (VALID_SKINS[name] === true) return false;
    if (Object.prototype.hasOwnProperty.call(extraSkins, name) && extraSkins[name]) return true;
    var src = window.__TELA_SHELL_EXTRA_SKINS__;
    if (!src) return false;
    if (Object.prototype.toString.call(src) === '[object Array]') return src.indexOf(name) >= 0;
    if (typeof src === 'object') return Object.prototype.hasOwnProperty.call(src, name) && !!src[name];
    return false;
  }

  function isValidShellName(value) {
    return typeof value === 'string' && (VALID_SKINS[value] === true ||
      (SAFE_EXTRA_SKIN_RE.test(value) && isExtraSkin(value)));
  }

  function resolveSkinName(value) {
    return isValidShellName(value) ? value : DEFAULT_SKIN;
  }

  function errorMessage(err) {
    return err && err.message ? err.message : String(err);
  }

  function storedSkin() {
    try {
      return normalizeSkin(window.localStorage && window.localStorage.getItem('tela.ui.skin'));
    } catch (e) {
      return DEFAULT_SKIN;
    }
  }

  function persistSkin(skin) {
    // Only legal product skins may ever be written to tela.ui.skin (never test/fixture names).
    if (VALID_SKINS[skin] !== true) return;
    try {
      if (window.localStorage) window.localStorage.setItem('tela.ui.skin', skin);
    } catch (e) {}
  }

  function shouldPersistProductSkin(target, options) {
    if (VALID_SKINS[target] !== true) return false;
    return !options || options.persist !== false;
  }

  function setStatus(text) {
    var el = document.getElementById('shellStatus');
    if (!el) return;
    el.textContent = text || '';
    if (text) {
      el.hidden = false;
      if (el.style) el.style.display = '';
    } else {
      el.hidden = true;
      if (el.style) el.style.display = 'none';
    }
  }

  function domReady() {
    if (document.readyState === 'loading') {
      return new Promise(function (resolve) {
        document.addEventListener('DOMContentLoaded', function () { resolve(); }, { once: true });
      });
    }
    return Promise.resolve();
  }

  function fetchText(url, kind) {
    if (typeof window.fetch !== 'function') {
      return Promise.reject(new Error('fetch unavailable; cannot load ' + (kind || 'shell resource') + ': ' + url));
    }
    return Promise.resolve(window.fetch(url, { cache: 'no-store' })).then(function (res) {
      if (!res || !res.ok) {
        throw new Error('failed to load ' + (kind || 'shell resource') + ': ' + url + (res && res.status ? ' (' + res.status + ')' : ''));
      }
      return res.text();
    });
  }

  function splitFragmentParts(html) {
    var out = {};
    var re = /<!--\s*@fragment:([A-Za-z0-9_-]+)\s*-->/g;
    var last = 0;
    var cur = 'default';
    var m;
    while ((m = re.exec(html))) {
      out[cur] = (out[cur] || '') + html.slice(last, m.index);
      cur = m[1];
      out[cur] = '';
      last = re.lastIndex;
    }
    out[cur] = (out[cur] || '') + html.slice(last);
    return out;
  }

  function parseSlotSpec(value) {
    var raw = String(value || '');
    var idx = raw.indexOf(':');
    if (idx < 0) return { name: raw, part: 'default' };
    return { name: raw.slice(0, idx), part: raw.slice(idx + 1) || 'default' };
  }

  function slotNamesFromHtml(html) {
    var names = [];
    var seen = Object.create(null);
    var re = /data-fragment="([^"]+)"/g;
    var m;
    while ((m = re.exec(String(html || '')))) {
      var spec = parseSlotSpec(m[1]);
      if (spec.name && !seen[spec.name]) { seen[spec.name] = true; names.push(spec.name); }
    }
    return names;
  }

  function loadFragment(name) {
    if (fragmentCache[name]) return Promise.resolve(fragmentCache[name]);
    var url = FRAGMENT_DIR + name + '.html';
    return fetchText(url, 'fragment').then(function (html) {
      var entry = { name: name, url: url, html: html, parts: splitFragmentParts(html) };
      fragmentCache[name] = entry;
      return entry;
    });
  }

  function loadFragmentsForHtml(html) {
    var names = slotNamesFromHtml(html);
    if (!names.length) return Promise.resolve({});
    return Promise.all(names.map(loadFragment)).then(function (entries) {
      var map = {};
      for (var i = 0; i < entries.length; i++) map[entries[i].name] = entries[i].parts;
      return map;
    });
  }

  function injectFragments(root, fragments) {
    var slots = root.querySelectorAll('[data-fragment]');
    for (var i = 0; i < slots.length; i++) {
      var slot = slots[i];
      var spec = parseSlotSpec(slot.getAttribute('data-fragment'));
      var parts = fragments && fragments[spec.name];
      if (!parts) throw new Error('missing fragment: ' + spec.name);
      var html = parts[spec.part];
      if (typeof html !== 'string') throw new Error('missing fragment part: ' + spec.name + ':' + spec.part);
      var tpl = document.createElement('template');
      tpl.innerHTML = html;
      var parent = slot.parentNode;
      if (!parent) throw new Error('fragment slot detached: ' + spec.name);
      parent.insertBefore(tpl.content, slot);
      parent.removeChild(slot);
    }
  }

  function refreshI18n() {
    try {
      if (window.I18n && typeof window.I18n.refresh === 'function') window.I18n.refresh();
    } catch (e) {}
  }

  function hasPreload(skin) {
    var p = window.__TELA_SHELL_PRELOAD__;
    var root = document.getElementById('shellRoot');
    if (!p || p.skin !== skin || !root) return false;
    return root.getAttribute('data-preloaded-skin') === skin;
  }

  function loadResources(skin) {
    if (cache[skin]) return Promise.resolve(cache[skin]);
    if (loading[skin]) return loading[skin];
    var base = './shells/' + skin + '/';
    var p = Promise.all([
      fetchText(base + 'shell.html'),
      fetchText(base + 'shell.css'),
      fetchText(base + 'shell.js'),
    ]).then(function (parts) {
      var res = { skin: skin, html: parts[0], css: parts[1], js: parts[2], preloaded: false, fragments: {} };
      return loadFragmentsForHtml(res.html).then(function (fragments) {
        res.fragments = fragments;
        cache[skin] = res;
        return res;
      });
    }).then(function (res) {
      delete loading[skin];
      return res;
    }, function (err) {
      delete loading[skin];
      throw err;
    });
    loading[skin] = p;
    return p;
  }

  function loadAndStage(skin, allowPreload) {
    if (allowPreload !== false && renderedSkin === null && hasPreload(skin)) {
      return Promise.resolve({ res: { skin: skin, preloaded: true }, stage: null });
    }
    return loadResources(skin).then(function (res) {
      var stage = document.createElement('div');
      try {
        stage.innerHTML = res.html;
        injectFragments(stage, res.fragments);
      } catch (err) {
        // Do not keep a resource or its fragments when the shell HTML cannot be staged
        // (e.g. stale/missing fragment part). Dropping the referenced fragment cache entries
        // lets a corrected retry re-fetch them instead of reusing a poisoned cache (S4).
        if (cache[skin] === res) delete cache[skin];
        try {
          slotNamesFromHtml(res.html).forEach(function (name) {
            if (fragmentCache[name]) delete fragmentCache[name];
          });
        } catch (e2) {}
        throw err;
      }
      return { res: res, stage: stage };
    });
  }

  // Shell controllers are classic IIFE scripts executed via indirect window.eval() (requires CSP script-src 'unsafe-eval').
  // They must not rely on top-level let/const global bindings between scripts; window.TelaShellHooks
  // is pre-seeded with { skin } and TelaShell APIs (onCleanup/abortController/...) are global.
  function runShellScript(skin, code) {
    var evalFn = window.eval;
    if (typeof evalFn !== 'function') {
      throw new Error('shell controller unavailable (eval missing) for ' + skin);
    }
    window.TelaShellHooks = { skin: skin };
    try {
      evalFn.call(window, code);
    } catch (err) {
      throw new Error('shell controller failed (' + skin + '): ' + errorMessage(err));
    }
    return window.TelaShellHooks;
  }

  function wrapHookError(err) {
    return new Error('shell hooks.onMount failed: ' + errorMessage(err));
  }

  function emitDom(name, detail) {
    try {
      var ev;
      if (typeof window.CustomEvent === 'function') {
        ev = new window.CustomEvent(name, { detail: detail });
      } else {
        ev = document.createEvent('CustomEvent');
        ev.initCustomEvent(name, false, false, detail);
      }
      document.dispatchEvent(ev);
    } catch (e) {}
  }

  function emitCore(name, detail) {
    try {
      if (window.TelaApp && typeof window.TelaApp.emit === 'function') window.TelaApp.emit(name, detail);
    } catch (e) {}
  }

  function emitUnmounted(prev) {
    var detail = {
      skin: prev.logicalSkin || prev.renderedSkin,
      renderedSkin: prev.renderedSkin,
      previousSkin: prev.logicalSkin || null,
    };
    emitCore('shell-unmounted', detail);
    emitDom('tela:shell-unmounted', detail);
  }

  function notifyCoreMounted(ctx, afterSync) {
    // During the very first mount (before TelaApp.init) core init itself binds/renders the initial DOM;
    // only post-init shell swaps run syncAfterShellMount (which re-binds new DOM / re-renders open UI).
    if (initCalled) {
      try {
        if (window.TelaApp && typeof window.TelaApp.syncAfterShellMount === 'function') {
          window.TelaApp.syncAfterShellMount(ctx);
        }
      } catch (e) {}
    }
    if (typeof afterSync === 'function') {
      try { afterSync(); } catch (e) {}
    }
    refreshI18n();
    emitCore('shell-mounted', {
      skin: ctx.skin,
      renderedSkin: ctx.renderedSkin,
      previousSkin: ctx.previousSkin,
      fallback: !!ctx.fallback,
      changed: !!ctx.changed,
    });
    if (ctx.previousSkin && ctx.previousSkin !== ctx.skin) {
      emitCore('skin-change', {
        skin: ctx.skin,
        renderedSkin: ctx.renderedSkin,
        previousSkin: ctx.previousSkin,
        fallback: !!ctx.fallback,
      });
    }
    emitDom('tela:shell-mounted', {
      skin: ctx.skin,
      renderedSkin: ctx.renderedSkin,
      previousSkin: ctx.previousSkin,
      fallback: !!ctx.fallback,
      changed: !!ctx.changed,
    });
  }

  function notifyRestored(hooks, ctx) {
    // Called after the runtime restored the UI snapshot (switch finalize / rollback) so shell controllers
    // can recompute shell-owned chrome that depends on restored DOM state (e.g. Precision step-nav
    // highlight = expanded pro card). Errors are isolated: a failing hook must never break a switch.
    if (!hooks || typeof hooks.onRestored !== 'function') return;
    try { hooks.onRestored(ctx || {}); } catch (e) {}
  }

  /* ================= cleanup scope / AbortController ================= */
  function createScope() {
    var controller = null;
    try {
      if (typeof window.AbortController === 'function') controller = new window.AbortController();
    } catch (e) { controller = null; }
    return { cleanups: [], controller: controller };
  }

  function onCleanup(fn) {
    if (typeof fn !== 'function') return function () {};
    if (!currentScope) currentScope = createScope();
    var scope = currentScope;
    scope.cleanups.push(fn);
    return function () {
      var i = scope.cleanups.indexOf(fn);
      if (i >= 0) scope.cleanups.splice(i, 1);
    };
  }

  function disposeScope(scope) {
    if (!scope) return;
    var fns = scope.cleanups.splice(0, scope.cleanups.length);
    for (var i = fns.length - 1; i >= 0; i--) {
      try { fns[i](); } catch (e) {}
    }
    if (scope.controller) {
      try { scope.controller.abort(); } catch (e) {}
    }
  }

  function cleanupCurrent() {
    if (currentScope) {
      disposeScope(currentScope);
    }
    currentScope = createScope();
  }

  /* ================= UI state snapshot / restore ================= */
  function getClassAttr(el) {
    try { return el.getAttribute ? (el.getAttribute('class') || '') : ''; } catch (e) { return ''; }
  }

  function snapshotAttrs(el) {
    var out = [];
    if (!el || !el.attributes) return out;
    for (var i = 0; i < el.attributes.length; i++) {
      var at = el.attributes[i];
      if (/^aria-/.test(at.name) || /^data-/.test(at.name)) out.push([at.name, at.value]);
    }
    return out;
  }

  /* ---- baseline-relative UI diff helpers ---- */
  function classTokensOf(el) {
    var s = getClassAttr(el);
    if (!s) return [];
    var parts = String(s).trim().split(/\s+/);
    var out = [];
    for (var i = 0; i < parts.length; i++) if (parts[i]) out.push(parts[i]);
    return out;
  }

  function classTokenMap(list) {
    var map = Object.create(null);
    for (var i = 0; i < (list || []).length; i++) map[list[i]] = true;
    return map;
  }

  function styleMapOf(el) {
    var map = Object.create(null);
    var st = el && el.style;
    if (!st) return map;
    for (var i = 0; i < st.length; i++) {
      var prop = st[i];
      if (!prop) continue;
      map[prop] = { value: st.getPropertyValue(prop), priority: st.getPropertyPriority(prop) || '' };
    }
    return map;
  }

  function attrMapOf(el) {
    var map = Object.create(null);
    var attrs = snapshotAttrs(el);
    for (var i = 0; i < attrs.length; i++) map[attrs[i][0]] = attrs[i][1];
    return map;
  }

  function elementBaseOf(el) {
    return {
      classes: classTokensOf(el),
      style: styleMapOf(el),
      attrs: attrMapOf(el),
      hidden: !!el.hidden,
    };
  }

  function emptyBase() {
    return { classes: [], style: Object.create(null), attrs: Object.create(null), hidden: false };
  }

  function captureShellBaseline(root) {
    var base = { ids: Object.create(null), extra: Object.create(null), details: Object.create(null) };
    if (!root) return base;
    var ids = root.querySelectorAll('[id]');
    for (var i = 0; i < ids.length; i++) {
      if (ids[i] && ids[i].id) base.ids[ids[i].id] = elementBaseOf(ids[i]);
    }
    var extraEls = root.querySelectorAll('[data-val], [data-v], [data-tab]');
    var extraCounters = Object.create(null);
    for (var ex = 0; ex < extraEls.length; ex++) {
      try { base.extra[extraControlKey(extraEls[ex], extraCounters)] = elementBaseOf(extraEls[ex]); } catch (e) {}
    }
    var detailEls = root.querySelectorAll('details');
    var detailCounters = Object.create(null);
    for (var di = 0; di < detailEls.length; di++) {
      try { base.details[detailsKey(detailEls[di], detailCounters)] = !!detailEls[di].open; } catch (e) {}
    }
    return base;
  }

  function diffElementBase(base, cur) {
    var b = base || emptyBase();
    var bClasses = b.classes || [];
    var cClasses = cur.classes || [];
    var bClassSet = classTokenMap(bClasses);
    var cClassSet = classTokenMap(cClasses);
    var classAdd = [];
    var classRemove = [];
    for (var i = 0; i < cClasses.length; i++) if (!bClassSet[cClasses[i]]) classAdd.push(cClasses[i]);
    for (var j = 0; j < bClasses.length; j++) if (!cClassSet[bClasses[j]]) classRemove.push(bClasses[j]);
    var bStyle = b.style || Object.create(null);
    var cStyle = cur.style || Object.create(null);
    var styleDiff = [];
    var seenStyle = Object.create(null);
    var prop;
    for (prop in cStyle) {
      if (!Object.prototype.hasOwnProperty.call(cStyle, prop)) continue;
      seenStyle[prop] = true;
      var cb = bStyle[prop];
      var curS = cStyle[prop];
      if (!cb || cb.value !== curS.value || (cb.priority || '') !== (curS.priority || '')) {
        styleDiff.push({ prop: prop, value: curS.value, priority: curS.priority || '' });
      }
    }
    for (prop in bStyle) {
      if (!Object.prototype.hasOwnProperty.call(bStyle, prop) || seenStyle[prop]) continue;
      styleDiff.push({ prop: prop, value: null, priority: '' });
    }
    var bAttrs = b.attrs || Object.create(null);
    var cAttrs = cur.attrs || Object.create(null);
    var attrSet = [];
    var attrRemove = [];
    var name;
    for (name in cAttrs) {
      if (!Object.prototype.hasOwnProperty.call(cAttrs, name)) continue;
      if (!Object.prototype.hasOwnProperty.call(bAttrs, name) || bAttrs[name] !== cAttrs[name]) {
        attrSet.push([name, cAttrs[name]]);
      }
    }
    for (name in bAttrs) {
      if (!Object.prototype.hasOwnProperty.call(bAttrs, name)) continue;
      if (!Object.prototype.hasOwnProperty.call(cAttrs, name)) attrRemove.push(name);
    }
    return {
      classAdd: classAdd,
      classRemove: classRemove,
      styleDiff: styleDiff,
      attrSet: attrSet,
      attrRemove: attrRemove,
      hidden: (!!cur.hidden !== !!b.hidden) ? !!cur.hidden : null,
    };
  }

  function buildFieldEntry(el, counters) {
    var tag = el.tagName ? el.tagName.toLowerCase() : '';
    var type = String(el.getAttribute && el.getAttribute('type') || '').toLowerCase();
    var id = el.id || '';
    var key;
    if (id) {
      key = 'id:' + id;
    } else {
      var name = (el.getAttribute && el.getAttribute('name')) || '';
      var sig = tag + '|' + type + '|' + name;
      var idx = counters[sig] || 0;
      counters[sig] = idx + 1;
      key = 'n:' + sig + '|' + idx;
    }
    var entry = { key: key, id: id, tag: tag, type: type };
    if (tag === 'select') {
      entry.value = el.value;
      entry.selectedIndex = el.selectedIndex;
      entry.multiple = !!el.multiple;
      // Preserve the full option structure (optgroup/disabled/aria/data attrs) for rebuilds.
      entry.optionsHtml = el.innerHTML;
      if (el.options) {
        entry.selected = [];
        for (var i = 0; i < el.options.length; i++) entry.selected.push(!!el.options[i].selected);
      }
    } else {
      if (type !== 'file') {
        try { entry.value = el.value; } catch (e) {}
      }
      entry.checked = !!el.checked;
    }
    return entry;
  }

  function detailsKey(el, counters) {
    if (el.id) return 'id:' + el.id;
    var sig = (el.getAttribute && (el.getAttribute('data-pg-topic') || el.getAttribute('data-prompt-kind'))) ||
      getClassAttr(el) || 'details';
    var idx = counters[sig] || 0;
    counters[sig] = idx + 1;
    return 'd:' + sig + '|' + idx;
  }

  function extraControlKey(el, counters) {
    var host = null;
    try { host = el.closest ? el.closest('[id]') : null; } catch (e) {}
    var hostId = (host && host.id) || '';
    var attrName = el.hasAttribute && el.hasAttribute('data-val') ? 'data-val' :
      (el.hasAttribute && el.hasAttribute('data-v') ? 'data-v' :
        (el.hasAttribute && el.hasAttribute('data-tab') ? 'data-tab' : ''));
    var val = attrName ? (el.getAttribute(attrName) || '') : '';
    var base = hostId + '|' + attrName + '|' + val;
    var idx = counters[base] || 0;
    counters[base] = idx + 1;
    return base + '|' + idx;
  }

  function captureUiState() {
    var root = document.getElementById('shellRoot') || document.body;
    var snap = {
      forms: [],
      open: [],
      aria: [],
      details: [],
      scroll: [],
      focusId: null,
      focusSelection: null,
      dom: [],
      toast: null,
      lightbox: null,
      ui: [],
      uiExtra: [],
    };
    if (!root) return snap;
    var fields = root.querySelectorAll('input, select, textarea');
    var counters = Object.create(null);
    for (var i = 0; i < fields.length; i++) snap.forms.push(buildFieldEntry(fields[i], counters));
    var base = currentBaseline || { ids: Object.create(null), extra: Object.create(null), details: Object.create(null) };
    var withIds = root.querySelectorAll('[id]');
    for (var j = 0; j < withIds.length; j++) {
      var el = withIds[j];
      if (!el || !el.id) continue;
      try {
        if (el.classList && el.classList.contains('open')) snap.open.push(el.id);
        if (el.hasAttribute && el.hasAttribute('aria-hidden')) snap.aria.push([el.id, el.getAttribute('aria-hidden')]);
        var baseRec = Object.prototype.hasOwnProperty.call(base.ids || {}, el.id) ? base.ids[el.id] : null;
        var diff = diffElementBase(baseRec, elementBaseOf(el));
        diff.id = el.id;
        snap.ui.push(diff);
      } catch (e) {}
    }
    var extraEls = root.querySelectorAll('[data-val], [data-v], [data-tab]');
    var extraCounters = Object.create(null);
    for (var ex = 0; ex < extraEls.length; ex++) {
      var exEl = extraEls[ex];
      try {
        var exKey = extraControlKey(exEl, extraCounters);
        var exBase = Object.prototype.hasOwnProperty.call(base.extra || {}, exKey) ? base.extra[exKey] : null;
        var exDiff = diffElementBase(exBase, elementBaseOf(exEl));
        exDiff.key = exKey;
        snap.uiExtra.push(exDiff);
      } catch (e) {}
    }
    var detailEls = root.querySelectorAll('details');
    var detailCounters = Object.create(null);
    for (var di = 0; di < detailEls.length; di++) {
      try {
        var dk = detailsKey(detailEls[di], detailCounters);
        var dOpen = !!detailEls[di].open;
        var bOpen = Object.prototype.hasOwnProperty.call(base.details || {}, dk) ? !!base.details[dk] : false;
        snap.details.push({ key: dk, open: dOpen, changed: dOpen !== bOpen });
      } catch (e) {}
    }
    var seenScroll = Object.create(null);
    for (var k = 0; k < withIds.length; k++) {
      var se = withIds[k];
      if (!se || !se.id || seenScroll[se.id]) continue;
      var st = typeof se.scrollTop === 'number' ? se.scrollTop : 0;
      var sl = typeof se.scrollLeft === 'number' ? se.scrollLeft : 0;
      var isKnownHost = se.id === 'appScroll' || se.id === 'termBox' || se.id === 'logDock' ||
        (se.classList && se.classList.contains('app-scroll'));
      if (st || sl || isKnownHost) {
        seenScroll[se.id] = true;
        snap.scroll.push({ id: se.id, top: st, left: sl });
      }
    }
    try {
      var ae = document.activeElement;
      if (ae && ae !== document.body && ae.id && root.contains(ae)) {
        snap.focusId = ae.id;
        if (typeof ae.selectionStart === 'number') {
          snap.focusSelection = { id: ae.id, start: ae.selectionStart, end: ae.selectionEnd };
        }
      }
    } catch (e) {}
    for (var d = 0; d < SNAP_DOM_IDS.length; d++) {
      var id = SNAP_DOM_IDS[d];
      var de = document.getElementById(id);
      if (!de) continue;
      snap.dom.push({
        id: id,
        html: de.innerHTML,
        className: getClassAttr(de),
        style: de.getAttribute('style') || '',
      });
    }
    var toastEl = document.getElementById('toast');
    if (toastEl) {
      snap.toast = {
        text: toastEl.textContent,
        className: getClassAttr(toastEl),
        style: toastEl.getAttribute('style') || '',
      };
    }
    // Lightbox image sources are attributes (not innerHTML), so they need their own snapshot entry (S6).
    var lbImg = document.getElementById('imgLightboxImg');
    var lbSrcImg = document.getElementById('imgLightboxSrc');
    var lbName = document.getElementById('imgLightboxName');
    if (lbImg || lbSrcImg || lbName) {
      snap.lightbox = {
        src: lbImg ? (lbImg.getAttribute('src') || '') : '',
        sourceSrc: lbSrcImg ? (lbSrcImg.getAttribute('src') || '') : '',
        name: lbName ? (lbName.textContent || '') : '',
      };
    }
    return snap;
  }

  function applyClassDiff(el, addTokens, removeTokens) {
    if (!el || !el.getAttribute) return;
    var curTokens = classTokensOf(el);
    var removed = classTokenMap(removeTokens || []);
    var seen = Object.create(null);
    var order = [];
    for (var i = 0; i < curTokens.length; i++) {
      var tok = curTokens[i];
      if (removed[tok] || seen[tok]) continue;
      seen[tok] = true;
      order.push(tok);
    }
    (addTokens || []).forEach(function (t) {
      if (t && !seen[t]) { seen[t] = true; order.push(t); }
    });
    var next = order.join(' ');
    try {
      if (getClassAttr(el) !== next) {
        if (next) el.setAttribute('class', next);
        else el.removeAttribute('class');
      }
    } catch (e) {}
  }

  function applyStyleDiff(el, diff, targetBaseStyle) {
    if (!el || !el.style || !diff) return;
    var base = targetBaseStyle || Object.create(null);
    try {
      diff.forEach(function (item) {
        if (!item || !item.prop) return;
        if (item.value === null || item.value === undefined) {
          if (!Object.prototype.hasOwnProperty.call(base, item.prop)) el.style.removeProperty(item.prop);
        } else {
          el.style.setProperty(item.prop, item.value, item.priority || '');
        }
      });
    } catch (e) {}
  }

  function applyAttrDiff(el, attrSet, attrRemove, targetBaseAttrs) {
    if (!el || !el.getAttribute) return;
    var base = targetBaseAttrs || Object.create(null);
    try {
      (attrRemove || []).forEach(function (name) {
        // Never delete an attribute that belongs to the target shell's own baseline.
        if (!Object.prototype.hasOwnProperty.call(base, name)) el.removeAttribute(name);
      });
      (attrSet || []).forEach(function (pair) {
        if (pair && pair[0]) el.setAttribute(pair[0], pair[1]);
      });
    } catch (e) {}
  }

  function applyElementDiff(el, rec, targetBase) {
    if (!el || !rec) return;
    var base = targetBase || emptyBase();
    applyClassDiff(el, rec.classAdd, rec.classRemove);
    if (rec.hidden !== null && rec.hidden !== undefined && !!el.hidden !== !!rec.hidden) {
      el.hidden = !!rec.hidden;
    }
    applyStyleDiff(el, rec.styleDiff, base.style);
    applyAttrDiff(el, rec.attrSet, rec.attrRemove, base.attrs);
  }

  function applySnapshotFields(snapshot, root) {
    var currentFields = root.querySelectorAll('input, select, textarea');
    var currentByKey = Object.create(null);
    var counters = Object.create(null);
    for (var i = 0; i < currentFields.length; i++) {
      var cur = currentFields[i];
      var ent = buildFieldEntry(cur, counters);
      if (!currentByKey[ent.key]) currentByKey[ent.key] = cur;
    }
    (snapshot.forms || []).forEach(function (entry) {
      var el = currentByKey[entry.key];
      if (!el) return;
      try {
        if (entry.tag === 'select') {
          if (typeof entry.optionsHtml === 'string') {
            // Rebuild the full option structure (optgroup/disabled/aria/data attrs) only when it differs.
            if (el.innerHTML !== entry.optionsHtml) el.innerHTML = entry.optionsHtml;
          } else if (Object.prototype.toString.call(entry.options) === '[object Array]') {
            el.textContent = '';
            entry.options.forEach(function (want) {
              var opt = document.createElement('option');
              opt.value = want.value;
              opt.textContent = want.text;
              if (want.lang) opt.setAttribute('lang', want.lang);
              if (want.dataLanguage) opt.setAttribute('data-language', want.dataLanguage);
              if (want.source) opt.setAttribute('data-language-source', want.source);
              el.appendChild(opt);
            });
          }
          if (entry.multiple && Object.prototype.toString.call(entry.selected) === '[object Array]' && el.options) {
            for (var mi = 0; mi < el.options.length; mi++) el.options[mi].selected = !!entry.selected[mi];
          } else if (typeof entry.value === 'string') {
            var found = false;
            for (var vi = 0; vi < el.options.length; vi++) {
              if (el.options[vi].value === entry.value) { found = true; break; }
            }
            if (found) el.value = entry.value;
            else if (typeof entry.selectedIndex === 'number' && entry.selectedIndex >= 0 && entry.selectedIndex < el.options.length) {
              el.selectedIndex = entry.selectedIndex;
            } else if (el.options.length) {
              el.selectedIndex = 0;
            }
          }
        } else {
          if (entry.type !== 'file' && typeof entry.value === 'string' && el.value !== entry.value) {
            el.value = entry.value;
          }
          if (typeof entry.checked === 'boolean' && el.checked !== entry.checked) el.checked = entry.checked;
        }
      } catch (e) {}
    });
  }

  function applySnapshotScrollAndFocus(snapshot) {
    (snapshot.scroll || []).forEach(function (s) {
      var el = document.getElementById(s.id);
      if (!el) return;
      try {
        if (el.scrollTop !== s.top) el.scrollTop = s.top;
        if (el.scrollLeft !== s.left) el.scrollLeft = s.left;
      } catch (e) {}
    });
    if (snapshot.focusId) {
      var fe = document.getElementById(snapshot.focusId);
      if (fe && typeof fe.focus === 'function') {
        try {
          fe.focus();
          if (snapshot.focusSelection && snapshot.focusSelection.id === snapshot.focusId &&
            typeof fe.setSelectionRange === 'function' && typeof snapshot.focusSelection.start === 'number') {
            try { fe.setSelectionRange(snapshot.focusSelection.start, snapshot.focusSelection.end); } catch (e) {}
          }
        } catch (e) {}
      }
    }
  }

  function restoreUiState(snapshot, opts) {
    if (!snapshot || typeof snapshot !== 'object') return false;
    var root = document.getElementById('shellRoot') || document.body;
    if (!root) return false;
    var fieldsOnly = !!(opts && opts.fieldsOnly);
    if (fieldsOnly) {
      applySnapshotFields(snapshot, root);
      applySnapshotScrollAndFocus(snapshot);
      return true;
    }
    // 1) DOM content of core-rendered containers. Class/style/attrs of these elements are handled by
    //    the baseline-relative UI diff below (never whole-string overwrite target base attributes).
    (snapshot.dom || []).forEach(function (item) {
      var el = document.getElementById(item.id);
      if (!el) return;
      try {
        if (el.innerHTML !== item.html) el.innerHTML = item.html;
      } catch (e) {}
    });
    // 2) Baseline-relative dynamic UI diffs: migrate only class tokens / inline style props / aria+data
    //    attrs / hidden that changed relative to the SOURCE shell's own baseline, merging onto the
    //    TARGET shell's baseline (never whole-string class/style/aria overwrite or base deletion).
    var targetBaseline = (opts && opts.baseline) || currentBaseline || captureShellBaseline(root);
    var targetIds = targetBaseline.ids || Object.create(null);
    (snapshot.ui || []).forEach(function (item) {
      var el = document.getElementById(item.id);
      if (!el) return;
      var base = Object.prototype.hasOwnProperty.call(targetIds, item.id) ? targetIds[item.id] : null;
      applyElementDiff(el, item, base);
    });
    var extraMap = Object.create(null);
    (snapshot.uiExtra || []).forEach(function (item) { if (item && item.key) extraMap[item.key] = item; });
    var targetExtra = targetBaseline.extra || Object.create(null);
    var extraEls = root.querySelectorAll('[data-val], [data-v], [data-tab]');
    var extraCounters = Object.create(null);
    for (var ex = 0; ex < extraEls.length; ex++) {
      var exEl = extraEls[ex];
      try {
        var key = extraControlKey(exEl, extraCounters);
        var rec = extraMap[key];
        if (!rec) continue;
        var exBase = Object.prototype.hasOwnProperty.call(targetExtra, key) ? targetExtra[key] : null;
        applyElementDiff(exEl, rec, exBase);
      } catch (e) {}
    }
    // 3) Baseline-relative <details> open state (only changed entries migrate; target base preserved).
    var detailElsNow = root.querySelectorAll('details');
    var detailCountersNow = Object.create(null);
    var detailElsMap = Object.create(null);
    for (var dd = 0; dd < detailElsNow.length; dd++) {
      try { detailElsMap[detailsKey(detailElsNow[dd], detailCountersNow)] = detailElsNow[dd]; } catch (e) {}
    }
    (snapshot.details || []).forEach(function (item) {
      if (!item || typeof item !== 'object') return;
      if (!item.changed) return;
      var del = detailElsMap[item.key];
      if (del) { try { del.open = !!item.open; } catch (e) {} }
    });
    // 4) toast text (its dynamic 'show' class / style / aria migrate via the UI diff above).
    if (snapshot.toast) {
      var te = document.getElementById('toast');
      if (te) {
        try {
          if (te.textContent !== snapshot.toast.text) te.textContent = snapshot.toast.text;
        } catch (e) {}
      }
    }
    // 4b) lightbox image src / name (S6: src attributes are not part of innerHTML snapshots).
    if (snapshot.lightbox) {
      try {
        var lbImgEl = document.getElementById('imgLightboxImg');
        if (lbImgEl) {
          if (snapshot.lightbox.src) lbImgEl.setAttribute('src', snapshot.lightbox.src);
          else lbImgEl.removeAttribute('src');
        }
        var lbSrcEl = document.getElementById('imgLightboxSrc');
        if (lbSrcEl) {
          if (snapshot.lightbox.sourceSrc) lbSrcEl.setAttribute('src', snapshot.lightbox.sourceSrc);
          else lbSrcEl.removeAttribute('src');
        }
        var lbNameEl = document.getElementById('imgLightboxName');
        if (lbNameEl && typeof snapshot.lightbox.name === 'string' && lbNameEl.textContent !== snapshot.lightbox.name) {
          lbNameEl.textContent = snapshot.lightbox.name;
        }
      } catch (e) {}
    }
    // 5) form controls (incl. dynamic fields and select option lists) + scroll + focus.
    applySnapshotFields(snapshot, root);
    applySnapshotScrollAndFocus(snapshot);
    return true;
  }

  /* ================= mount / rollback transaction ================= */
  function findShellStyleEl() {
    var list = document.querySelectorAll('style[data-shell-css]');
    return list.length ? list[0] : null;
  }

  function mountPrepared(res, cfg) {
    cfg = cfg || {};
    return new Promise(function (resolve, reject) {
      var root = document.getElementById('shellRoot');
      if (!root) { reject(new Error('missing #shellRoot')); return; }
      var preloaded = !!res.preloaded;
      var prev = {
        hooks: window.TelaShellHooks || null,
        scope: currentScope,
        resources: currentResources,
        renderedSkin: renderedSkin,
        logicalSkin: currentSkin,
        styleEl: mountedStyleEl || null,
        mountContext: lastMountContext || null,
        baseline: currentBaseline || null,
      };
      var snapshot = cfg.snapshot || null;
      var stage = cfg.stage || null;
      if (!preloaded && !stage) {
        try {
          stage = document.createElement('div');
          stage.innerHTML = res.html;
          injectFragments(stage, res.fragments);
        } catch (stageErr) {
          reject(stageErr);
          return;
        }
      }
      if (prev.resources && prev.renderedSkin) {
        emitUnmounted(prev);
        if (prev.scope) disposeScope(prev.scope);
        if (prev.hooks && typeof prev.hooks.onUnmount === 'function') {
          try {
            prev.hooks.onUnmount({
              skin: prev.logicalSkin || prev.renderedSkin,
              renderedSkin: prev.renderedSkin,
              root: root,
            });
          } catch (e) {}
        }
      } else if (prev.scope) {
        disposeScope(prev.scope);
      }

      if (preloaded) {
        var preScope = createScope();
        currentScope = preScope;
        var preHooks = window.TelaShellHooks;
        var preCtx = {
          skin: cfg.requested || res.skin,
          renderedSkin: res.skin,
          root: root,
          fallback: !!cfg.fallback,
          previousSkin: prev.logicalSkin || prev.renderedSkin || null,
          signal: preScope.controller ? preScope.controller.signal : undefined,
          changed: false,
        };
        var preErr = null;
        var preRet = null;
        if (preHooks && typeof preHooks.onMount === 'function') {
          try { preRet = preHooks.onMount(preCtx); } catch (e) { preErr = wrapHookError(e); }
        }
        var finishPre = function (err) {
          if (err) {
            var wrapped = (preErr === null) ? wrapHookError(err) : err;
            disposeScope(preScope);
            currentScope = createScope();
            window.TelaShellHooks = prev.hooks;
            reject(wrapped);
            return;
          }
          var styleEl = prev.styleEl || findShellStyleEl();
          mountedStyleEl = styleEl || mountedStyleEl;
          renderedSkin = res.skin;
          currentResources = res;
          // I1: a fallback mount adopts the actually rendered shell skin (never the failed target).
          currentSkin = cfg.fallback ? res.skin : (cfg.requested || res.skin);
          lastMountContext = preCtx;
          TelaShell.current = currentSkin;
          TelaShell.renderedSkin = renderedSkin;
          try { document.documentElement.dataset.skin = currentSkin; } catch (e) {}
          if (cfg.persist) persistSkin(currentSkin);
          // Record this shell's own baseline after its onMount completed, before any snapshot restore.
          currentBaseline = captureShellBaseline(root);
          notifyCoreMounted(preCtx);
          setStatus('');
          lastError = null;
          resolve(res);
        };
        if (preErr) { finishPre(preErr); return; }
        if (preRet && typeof preRet.then === 'function') {
          preRet.then(function () { finishPre(null); }, function (e) { finishPre(e); });
        } else {
          finishPre(null);
        }
        return;
      }

      // Snapshot previous DOM/style for rollback.
      var backup = document.createDocumentFragment();
      while (root.firstChild) backup.appendChild(root.firstChild);
      var oldStyles = [];
      var oldStyleNodes = document.querySelectorAll('style[data-shell-css]');
      for (var si = 0; si < oldStyleNodes.length; si++) {
        var oldEl = oldStyleNodes[si];
        oldStyles.push({ el: oldEl, parent: oldEl.parentNode, next: oldEl.nextSibling });
        if (oldEl.parentNode) {
          try { oldEl.parentNode.removeChild(oldEl); } catch (e) {}
        }
      }

      var newScope = createScope();
      currentScope = newScope;
      var newStyleEl = document.createElement('style');
      newStyleEl.setAttribute('data-shell-css', res.skin);
      newStyleEl.textContent = res.css;
      (document.head || document.documentElement).appendChild(newStyleEl);
      while (stage.firstChild) root.appendChild(stage.firstChild);

      var ctx = {
        skin: cfg.requested || res.skin,
        renderedSkin: res.skin,
        root: root,
        fallback: !!cfg.fallback,
        previousSkin: prev.logicalSkin || prev.renderedSkin || null,
        signal: newScope.controller ? newScope.controller.signal : undefined,
        changed: true,
      };
      var mountError = null;
      var hookRet = null;
      var hooks = null;
      try {
        hooks = runShellScript(res.skin, res.js);
      } catch (e) {
        mountError = e;
      }
      if (!mountError && hooks && typeof hooks.onMount === 'function') {
        try { hookRet = hooks.onMount(ctx); } catch (e) { mountError = wrapHookError(e); }
      }

      function rollback() {
        try {
          if (window.TelaShellHooks && typeof window.TelaShellHooks.onUnmount === 'function') {
            window.TelaShellHooks.onUnmount({ skin: ctx.skin, renderedSkin: ctx.renderedSkin, root: root });
          }
        } catch (e) {}
        disposeScope(newScope);
        if (newStyleEl && newStyleEl.parentNode) {
          try { newStyleEl.parentNode.removeChild(newStyleEl); } catch (e) {}
        }
        while (root.firstChild) root.removeChild(root.firstChild);
        if (backup.childNodes.length) root.appendChild(backup);
        for (var oi = 0; oi < oldStyles.length; oi++) {
          var rec = oldStyles[oi];
          if (!rec || !rec.el) continue;
          try {
            if (rec.next && rec.next.parentNode === rec.parent) rec.parent.insertBefore(rec.el, rec.next);
            else (rec.parent || document.head || document.documentElement).appendChild(rec.el);
          } catch (e) {}
        }
        window.TelaShellHooks = prev.hooks;
        renderedSkin = prev.renderedSkin;
        currentResources = prev.resources;
        mountedStyleEl = prev.styleEl || (oldStyles[0] && oldStyles[0].el) || null;
        lastMountContext = prev.mountContext;
        TelaShell.renderedSkin = prev.renderedSkin;
        TelaShell.current = prev.logicalSkin;
        currentScope = createScope();
        currentBaseline = prev.baseline || null;
        var reMountResult = null;
        var oldCtx = null;
        if (prev.resources && prev.renderedSkin) {
          oldCtx = prev.mountContext || {
            skin: prev.logicalSkin || prev.renderedSkin,
            renderedSkin: prev.renderedSkin,
            root: root,
            fallback: false,
            previousSkin: null,
            signal: currentScope.controller ? currentScope.controller.signal : undefined,
            changed: false,
          };
          oldCtx.signal = currentScope.controller ? currentScope.controller.signal : undefined;
          // Preserve prev.hooks instance: do NOT re-execute the old shell.js top-level side effects.
          // Only re-run its idempotent onMount against a fresh scope, awaiting/isolating async results.
          window.TelaShellHooks = prev.hooks;
          try {
            if (prev.hooks && typeof prev.hooks.onMount === 'function') {
              reMountResult = prev.hooks.onMount(oldCtx);
            }
          } catch (e) {}
          lastMountContext = oldCtx;
        }
        var finishRollback = function () {
          if (prev.resources && prev.renderedSkin) {
            if (oldCtx) lastMountContext = oldCtx;
            // Restore snapshot only AFTER awaited old onMount settles, so async old onMount DOM/form
            // mutations cannot overwrite the restored state (and are overwritten by it).
            if (snapshot) {
              try { restoreUiState(snapshot, { baseline: prev.baseline }); } catch (e) {}
            }
          }
          currentBaseline = prev.baseline || null;
          var restoreSkin = prev.renderedSkin || prev.logicalSkin;
          if (restoreSkin) {
            try { document.documentElement.dataset.skin = restoreSkin; } catch (e) {}
            currentSkin = restoreSkin;
            TelaShell.current = restoreSkin;
          }
          notifyRestored(prev.hooks, oldCtx || prev.mountContext);
        };
        if (reMountResult && typeof reMountResult.then === 'function') {
          return Promise.resolve(reMountResult).then(finishRollback, finishRollback);
        }
        finishRollback();
        return Promise.resolve();
      }

      function finalize() {
        mountedStyleEl = newStyleEl;
        renderedSkin = res.skin;
        currentResources = res;
        currentSkin = cfg.fallback ? res.skin : (cfg.requested || res.skin);
        lastMountContext = ctx;
        TelaShell.current = currentSkin;
        TelaShell.renderedSkin = renderedSkin;
        try { document.documentElement.dataset.skin = currentSkin; } catch (e) {}
        if (cfg.persist) persistSkin(currentSkin);
        // Baseline: target shell's own class/style/aria/data after its onMount, before restoring old state.
        var targetBaseline = captureShellBaseline(root);
        currentBaseline = targetBaseline;
        if (snapshot) {
          try { restoreUiState(snapshot, { baseline: targetBaseline }); } catch (e) {}
        }
        notifyCoreMounted(ctx, function () {
          // Core sync/re-render may rewrite form fields/modal content; re-apply snapshot fields,
          // select option structure/scroll/focus as final authority (no innerHTML/class replacement).
          if (snapshot) restoreUiState(snapshot, { fieldsOnly: true });
        });
        notifyRestored(hooks, ctx);
        setStatus('');
        lastError = null;
        resolve(res);
      }

      if (mountError) {
        rollback().then(function () { reject(mountError); });
        return;
      }
      if (hookRet && typeof hookRet.then === 'function') {
        hookRet.then(function () {
          try { finalize(); } catch (e) {
            rollback().then(function () { reject(e); });
          }
        }, function (e) {
          rollback().then(function () { reject(wrapHookError(e)); });
        });
      } else {
        try { finalize(); } catch (e) {
          rollback().then(function () { reject(e); });
        }
      }
    });
  }

  /* ================= initAppOnce / initial mount ================= */
  function appWaitTimeout() {
    var configured = Number(window.__TELA_APP_INIT_TIMEOUT_MS__);
    return (isFinite(configured) && configured > 0) ? configured : DEFAULT_INIT_TIMEOUT_MS;
  }

  function waitForTelaApp() {
    if (window.TelaApp && typeof window.TelaApp.init === 'function') {
      return Promise.resolve(window.TelaApp);
    }
    var limit = appWaitTimeout();
    return new Promise(function (resolve, reject) {
      var done = false;
      var timer = null;
      function finish(err, app) {
        if (done) return;
        done = true;
        try { document.removeEventListener('DOMContentLoaded', check); } catch (e) {}
        try { window.removeEventListener('load', check); } catch (e) {}
        if (timer) { try { window.clearTimeout(timer); } catch (e) {} timer = null; }
        if (err) reject(err); else resolve(app);
      }
      function check() {
        if (window.TelaApp && typeof window.TelaApp.init === 'function') finish(null, window.TelaApp);
      }
      document.addEventListener('DOMContentLoaded', check);
      window.addEventListener('load', check);
      timer = window.setTimeout(function () {
        finish(new Error('TelaApp.init unavailable after ' + limit + 'ms'));
      }, limit);
      if (document.readyState !== 'loading') window.setTimeout(check, 0);
    });
  }

  function initAppOnce() {
    if (initCalled) return Promise.resolve();
    if (initStarting) {
      return waitForTelaApp().then(function (app) {
        if (!initCalled && app && typeof app.init === 'function') { initCalled = true; return app.init(); }
        return null;
      });
    }
    initStarting = true;
    return waitForTelaApp().then(function (app) {
      initStarting = false;
      if (initCalled) return null;
      initCalled = true;
      if (app && typeof app.init === 'function') return app.init();
      return null;
    }, function (err) {
      initStarting = false;
      throw err;
    });
  }

  function initialMount(rawSkin) {
    var requested = normalizeSkin(rawSkin);
    var fallbackErr = null;
    function attempt(skin) {
      return loadAndStage(skin, true).then(function (bundle) {
        return { bundle: bundle, requested: requested, fallbackError: fallbackErr };
      });
    }
    return attempt(requested).catch(function (err) {
      if (requested === DEFAULT_SKIN) throw err;
      fallbackErr = err;
      return attempt(DEFAULT_SKIN);
    }).then(function (out) {
      var bundle = out.bundle;
      var fallback = !!fallbackErr;
      return mountPrepared(bundle.res, {
        // I1: on fallback adopt the actually rendered shell skin; persist that legal default so the
        // next launch does not repeat the failed load (never persist the failed target).
        requested: fallback ? bundle.res.skin : requested,
        fallback: fallback,
        stage: bundle.stage,
        persist: fallback,
        initial: true,
      }).then(function () {
        if (fallback) {
          setStatus('shell "' + requested + '" failed to load, using default shell "' + bundle.res.skin + '": ' + errorMessage(fallbackErr));
          if (typeof window.syncSkinControls === 'function') {
            try { window.syncSkinControls(bundle.res.skin); } catch (e) {}
          }
        } else {
          setStatus('');
        }
        return currentResources;
      });
    });
  }

  function startInitial(rawSkin) {
    if (initialPromise) return initialPromise;
    initialPromise = initialMount(rawSkin).then(function (res) {
      return initAppOnce().then(function () {
        scheduleIdlePreload();
        return res;
      });
    }).catch(function (err) {
      initialPromise = null;
      throw err;
    });
    return initialPromise;
  }

  function mount(skin) {
    if (renderedSkin && currentResources) {
      var target = resolveSkinName(skin);
      if (target === renderedSkin && target === currentSkin) return Promise.resolve(currentResources);
      return switchSkin(skin, { fromMount: true });
    }
    return domReady().then(function () { return startInitial(skin); });
  }

  /* ================= preload ================= */
  function scheduleIdlePreload() {
    if (idlePreloadScheduled) return;
    idlePreloadScheduled = true;
    var run = function () {
      try {
        var other = (currentSkin === 'instrument-desk' || renderedSkin === 'instrument-desk') ? 'precision' : 'instrument-desk';
        if (other === renderedSkin || cache[other]) return;
        TelaShell.preload(other).catch(function () {});
      } catch (e) {}
    };
    try {
      if (typeof window.requestIdleCallback === 'function') {
        window.requestIdleCallback(run, { timeout: 1500 });
      } else if (typeof window.setTimeout === 'function') {
        window.setTimeout(run, IDLE_PRELOAD_DELAY_MS);
      }
    } catch (e) {}
  }

  function preload(skin) {
    var name = isValidShellName(skin) ? skin : null;
    if (!name) {
      return Promise.resolve({ ok: false, skin: skin, error: new Error('invalid skin: ' + String(skin)) });
    }
    if (cache[name]) {
      return Promise.resolve({ ok: true, skin: name, cached: true, resources: cache[name] });
    }
    return loadResources(name).then(function (res) {
      return { ok: true, skin: name, cached: false, resources: res };
    }, function (err) {
      return { ok: false, skin: name, error: err };
    });
  }

  /* ================= switch ================= */
  function enqueueSwitch(fn) {
    var run = switchQueue.then(fn, fn);
    switchQueue = run.then(function () {}, function () {});
    return run;
  }

  function restoreStoredSkin(prevStored) {
    // I1: undo a failed setUiSkin's optimistic storage write — keep the previous legal value, and
    // never leave a failed target behind when the first-run storage was empty/invalid.
    try {
      if (!window.localStorage) return;
      if (prevStored === 'precision' || prevStored === 'instrument-desk') {
        window.localStorage.setItem('tela.ui.skin', prevStored);
      } else {
        window.localStorage.removeItem('tela.ui.skin');
      }
    } catch (e) {}
  }

  function restoreRenderedShellAfterFailure() {
    // I1: after a failed switch the rendered shell must keep owning the page: logical skin, data-skin,
    // TelaShell.current, skin controls and rail width all point back at the actually mounted shell.
    var usable = renderedSkin;
    if (usable) {
      currentSkin = usable;
      TelaShell.current = usable;
      try { document.documentElement.dataset.skin = usable; } catch (e) {}
    } else {
      TelaShell.current = currentSkin;
    }
    TelaShell.renderedSkin = renderedSkin;
    if (usable && typeof window.syncSkinControls === 'function') {
      try { window.syncSkinControls(usable); } catch (e) {}
    }
    if (typeof window.syncRailWidthForSkin === 'function') {
      try { window.syncRailWidthForSkin(); } catch (e) {}
    }
  }

  function handleSwitchFailure(target, err, fromSetUiSkin, options) {
    var currentRendered = renderedSkin;
    var msg;
    if (currentRendered && target !== currentRendered) {
      msg = 'shell "' + target + '" failed to load, keeping current shell "' + currentRendered + '": ' + errorMessage(err);
    } else {
      msg = 'shell "' + target + '" failed to load: ' + errorMessage(err);
    }
    setStatus(msg);
    restoreRenderedShellAfterFailure();
    if (fromSetUiSkin && options && options.persist) restoreStoredSkin(options.prevStored);
  }

  function reactivateRenderedShell(target, options) {
    var prevLogical = currentSkin;
    currentSkin = target;
    try { document.documentElement.dataset.skin = target; } catch (e) {}
    if (options && options.persist) persistSkin(target);
    TelaShell.current = target;
    TelaShell.renderedSkin = renderedSkin;
    setStatus('');
    lastError = null;
    var ctx = {
      skin: target,
      renderedSkin: renderedSkin,
      previousSkin: prevLogical,
      fallback: false,
      changed: false,
      reactivated: true,
    };
    try {
      if (window.TelaApp && typeof window.TelaApp.syncAfterShellMount === 'function') {
        window.TelaApp.syncAfterShellMount(ctx);
      }
    } catch (e) {}
    refreshI18n();
    if (prevLogical && prevLogical !== target) {
      emitCore('skin-change', { skin: target, renderedSkin: renderedSkin, previousSkin: prevLogical, fallback: false });
    }
    return currentResources;
  }

  function performSwitch(opId, target, options) {
    var root = document.getElementById('shellRoot');
    if (!root) return Promise.reject(new Error('missing #shellRoot'));
    options = options || {};
    if (renderedSkin && currentResources && initCalled && target === renderedSkin) {
      if (target === currentSkin) {
        if (options.persist) persistSkin(target);
        if (typeof window.syncSkinControls === 'function') { try { window.syncSkinControls(target); } catch (e) {} }
        setStatus('');
        lastError = null;
        return Promise.resolve(currentResources);
      }
      return Promise.resolve(reactivateRenderedShell(target, options));
    }
    // K1: setUiSkin() writes html[data-skin] synchronously for its return contract; this microtask
    // runs before paint, so restore the rendered shell's scope attribute here and keep it until
    // finalize() switches to the target after mounting. The old shell keeps its scoped CSS (layout,
    // .app display:grid, scrollbar/scrollTop) while the target resources are fetched.
    if (renderedSkin && document.documentElement.dataset.skin !== renderedSkin) {
      try { document.documentElement.dataset.skin = renderedSkin; } catch (e) {}
      if (typeof window.syncRailWidthForSkin === 'function') { try { window.syncRailWidthForSkin(); } catch (e) {} }
    }
    // Capture the UI snapshot BEFORE the fetch, while the old shell is still fully styled/mounted.
    var snapshot = (renderedSkin && currentResources) ? captureUiState() : null;
    return loadAndStage(target, false).then(function (bundle) {
      if (opId !== opSeq) {
        var stale = new Error('shell switch superseded: ' + target);
        stale.code = 'STALE_SWITCH';
        throw stale;
      }
      return mountPrepared(bundle.res, {
        requested: target,
        fallback: false,
        stage: bundle.stage,
        snapshot: snapshot || captureUiState(),
        persist: !!options.persist,
        initial: false,
      });
    });
  }

  function switchSkin(skin, options) {
    options = options || {};
    var target = resolveSkinName(skin);
    // Ruling: product skins (precision/instrument-desk) default persist=true on successful switch;
    // non-product fixture skins never persist (pass {persist:false} in tests for clarity).
    var effectiveOptions = {};
    for (var k in options) {
      if (Object.prototype.hasOwnProperty.call(options, k)) effectiveOptions[k] = options[k];
    }
    effectiveOptions.persist = shouldPersistProductSkin(target, options);
    var opId = ++opSeq;
    var fromSetUiSkin = !!effectiveOptions.fromSetUiSkin;
    var run = function () {
      if (opId !== opSeq) {
        var stale = new Error('shell switch superseded: ' + target);
        stale.code = 'STALE_SWITCH';
        return Promise.reject(stale);
      }
      if (!renderedSkin && !initCalled) {
        return TelaShell.ready.then(function () {
          if (opId !== opSeq) {
            var stale2 = new Error('shell switch superseded: ' + target);
            stale2.code = 'STALE_SWITCH';
            throw stale2;
          }
          return performSwitch(opId, target, effectiveOptions);
        });
      }
      return performSwitch(opId, target, effectiveOptions);
    };
    var p = enqueueSwitch(run).catch(function (err) {
      if (err && err.code === 'STALE_SWITCH') throw err;
      if (opId !== opSeq) throw err;
      // A shell resource that failed initialization must not poison the memory cache: allow retry.
      if (target && cache[target] && renderedSkin !== target) {
        try { delete cache[target]; } catch (e) {}
      }
      lastError = err;
      handleSwitchFailure(target, err, fromSetUiSkin, effectiveOptions);
      throw err;
    });
    pendingIdle = p.then(function (res) {
      return { ok: true, skin: target, resources: res };
    }, function (err) {
      return { ok: false, skin: target, error: err };
    });
    return p;
  }

  function whenIdle() {
    return pendingIdle ? pendingIdle.then(function (v) { return v; }) : Promise.resolve({ ok: true });
  }

  function getAbortControllerProp() {
    return currentScope && currentScope.controller ? currentScope.controller : null;
  }

  function getSignalProp() {
    var c = getAbortControllerProp();
    return c ? c.signal : null;
  }

  var TelaShell = {
    ready: null,
    current: null,
    renderedSkin: null,
    defaultSkin: DEFAULT_SKIN,
    normalizeSkin: normalizeSkin,
    registerExtraSkin: function (name) {
      if (typeof name !== 'string' || !SAFE_EXTRA_SKIN_RE.test(name) || VALID_SKINS[name] === true) return false;
      extraSkins[name] = true;
      return true;
    },
    getSkin: function () { return currentSkin; },
    getRenderedSkin: function () { return renderedSkin; },
    mount: mount,
    switch: switchSkin,
    setSkin: switchSkin,
    preload: preload,
    captureUiState: captureUiState,
    restoreUiState: restoreUiState,
    onCleanup: onCleanup,
    cleanup: cleanupCurrent,
    whenIdle: whenIdle,
    cache: cache,
    fragmentCache: fragmentCache,
    initAppOnce: initAppOnce,
    extraSkins: extraSkins,
    get lastError() { return lastError; },
  };
  try {
    Object.defineProperty(TelaShell, 'abortController', {
      get: getAbortControllerProp,
      enumerable: true,
      configurable: true,
    });
    Object.defineProperty(TelaShell, 'signal', {
      get: getSignalProp,
      enumerable: true,
      configurable: true,
    });
  } catch (e) {}
  window.TelaShell = TelaShell;

  TelaShell.ready = domReady().then(function () {
    return startInitial(storedSkin());
  }).catch(function (err) {
    setStatus('shell load failed: ' + errorMessage(err));
    try { if (window.console && console.warn) console.warn('[TelaShell] mount failed:', err); } catch (e) {}
    throw err;
  });
  if (TelaShell.ready && typeof TelaShell.ready.catch === 'function') {
    TelaShell.ready.catch(function () {});
  }
})();
