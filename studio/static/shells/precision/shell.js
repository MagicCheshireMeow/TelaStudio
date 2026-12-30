/* Tela Studio Precision shell controller (T7).
 * Owns shell-only rendering/interaction: task chrome (title/description/CTA), the secondary step
 * navigation generated from the real form step cards, the hardware pill (real /api/hw summary via
 * getHardwareSummary()/hw-update), theme system hint, responsive secondary drawer toggle, and
 * relocating the real #begStageHost/#proStageHost nodes into the result pane. All business logic
 * stays in core/app-core.js; state is read through TelaApp/core queries and events. */
(function () {
  'use strict';
  var hooks = window.TelaShellHooks = window.TelaShellHooks || { skin: 'precision' };
  hooks.skin = 'precision';

  var TASKS = ['video', 'swap', 'image', 'upscale'];
  var TASK_META = {
    swap: { nameKey: 'tab.swap', nameFallback: '视频换人', desc: '上传角色图与原视频', stageKey: '换人对比舞台', stageFallback: '换人对比舞台' },
    video: { nameKey: 'tab.video', nameFallback: '视频生成', desc: '不传图就是纯文字生成有声视频', stageKey: '视频成片舞台', stageFallback: '视频成片舞台' },
    image: { nameKey: 'tab.image', nameFallback: '超清生图', desc: '商业级超清大图', stageKey: '超清摄影灯箱', stageFallback: '超清摄影灯箱' },
    upscale: { nameKey: 'tab.upscale', nameFallback: '高清超分', desc: '视频与图像高清超分', stageKey: '原生高清超分舞台', stageFallback: '原生高清超分舞台' },
  };

  function byId(id) { try { return document.getElementById(id); } catch (e) { return null; } }
  function appCall(name) {
    try { if (window.TelaApp && typeof window.TelaApp[name] === 'function') return window.TelaApp[name](); } catch (e) {}
    return null;
  }
  function getTaskKey() { var t = appCall('getTask'); return TASKS.indexOf(t) >= 0 ? t : 'video'; }
  function getModeKey() { var m = appCall('getMode'); return m === 'pro' ? 'pro' : 'beginner'; }
  function trKey(key, fallback) {
    try {
      var v = window.I18n && typeof window.I18n.t === 'function' ? window.I18n.t(key) : null;
      if (typeof v === 'string' && v && v !== key) return v;
    } catch (e) {}
    return fallback == null ? key : fallback;
  }
  function trSource(source) {
    try {
      var v = window.I18n && typeof window.I18n.text === 'function' ? window.I18n.text(source) : null;
      if (typeof v === 'string' && v) return v;
    } catch (e) {}
    return source;
  }
  function ctaSource(task) {
    if (task === 'swap' && typeof window.getSwapCtaLabel === 'function') {
      try { return window.getSwapCtaLabel(); } catch (e) {}
    }
    return { swap: '开始人物替换', video: '开始生成有声视频', image: '生成超清大图', upscale: '开始原生高清超分' }[task] || '开始生成';
  }
  function setText(el, text) { if (el && el.textContent !== text) el.textContent = text; }

  function placeStageHosts() {
    var host = byId('resultStageHost');
    if (!host) return;
    ['begStageHost', 'proStageHost'].forEach(function (id) {
      var node = byId(id);
      if (node && node.parentNode !== host) host.appendChild(node);
    });
  }

  function syncCtaLabels() {
    var task = getTaskKey();
    var text = trSource(ctaSource(task));
    setText(byId('startBtnLabel'), text);
    setText(byId('resultStartLabel'), text);
  }

  function syncTaskChrome() {
    var task = getTaskKey();
    var meta = TASK_META[task] || TASK_META.video;
    var mode = getModeKey();
    var name = trKey(meta.nameKey, meta.nameFallback);
    setText(byId('secTaskTitle'), name);
    setText(byId('crumbTask'), name);
    setText(byId('secTaskDesc'), trSource(meta.desc));
    setText(byId('resultTitle'), trSource(meta.stageKey) || meta.stageFallback);
    syncCtaLabels();
    TASKS.forEach(function (k) {
      var tab = byId('tab-' + k);
      if (!tab) return;
      tab.classList.toggle('active', k === task);
      if (k === task) tab.setAttribute('aria-current', 'page');
      else tab.removeAttribute('aria-current');
    });
    var bBeg = byId('btn-beg'), bPro = byId('btn-pro');
    if (bBeg) { bBeg.classList.toggle('active', mode === 'beginner'); bBeg.setAttribute('aria-checked', mode === 'beginner' ? 'true' : 'false'); }
    if (bPro) { bPro.classList.toggle('active', mode === 'pro'); bPro.setAttribute('aria-checked', mode === 'pro' ? 'true' : 'false'); }
  }

  function syncThemeHint() {
    var hint = byId('sysHint');
    if (!hint) return;
    var pref = 'light', effective = 'light';
    try {
      var st = typeof window.getThemeState === 'function' ? window.getThemeState() : null;
      if (st) { pref = st.pref || pref; effective = st.effective || effective; }
      else if (typeof window.getThemePref === 'function') {
        pref = window.getThemePref();
        effective = typeof window.resolveEffectiveTheme === 'function' ? window.resolveEffectiveTheme(pref) : (pref === 'dark' ? 'dark' : 'light');
      }
    } catch (e) {}
    if (pref !== 'auto') { hint.textContent = ''; return; }
    hint.textContent = trKey('当前', '当前') + ' ' + trSource(effective === 'dark' ? '暗色模式' : '浅色模式');
  }

  function syncHwPill(data) {
    var el = byId('hwPillText');
    if (!el) return;
    var d = data;
    if (!d) {
      try { d = typeof window.getHardwareSummary === 'function' ? window.getHardwareSummary() : null; } catch (e) { d = null; }
    }
    var text = '--';
    if (d && d.ok && d.gpuOk) {
      var name = String(d.gpuName || '').trim();
      var used = d.vramUsedGb, total = d.vramTotalGb;
      var mem = '';
      if (used != null && total != null) mem = (Math.round(Number(used) * 10) / 10) + '/' + (Math.round(Number(total) * 10) / 10) + 'G';
      else if (total != null) mem = (Math.round(Number(total) * 10) / 10) + 'G';
      text = (name || 'GPU') + (mem ? ' · ' + mem : '');
    }
    el.textContent = text;
  }

  function syncQueueBadge(payload) {
    var badge = byId('taskDrawerBadge');
    if (!badge) return;
    var counts = payload && payload.counts;
    var n = counts && typeof counts.badge === 'number' ? counts.badge : null;
    if (n == null) {
      try { var q = typeof window.getQueueSummary === 'function' ? window.getQueueSummary() : null; if (q && q.counts) n = q.counts.badge; } catch (e) {}
    }
    if (n == null) return;
    badge.textContent = String(n);
    badge.classList.toggle('idle', n === 0);
  }

  function activeCards() {
    var mode = getModeKey();
    var task = getTaskKey();
    var cards = [];
    if (mode === 'pro') {
      try { if (typeof window.stepCardsOf === 'function') cards = window.stepCardsOf(task) || []; } catch (e) { cards = []; }
      if (!cards.length) {
        var box = byId('p-' + task);
        if (box) cards = Array.prototype.filter.call(box.children || [], function (c) { return c.classList && c.classList.contains('card'); });
      }
    } else {
      var b = byId('b-' + task);
      if (b) cards = Array.prototype.filter.call(b.children || [], function (c) { return c.classList && c.classList.contains('card'); });
    }
    return cards;
  }

  function cardTitle(card) {
    var t = card.querySelector ? card.querySelector('.step-t') : null;
    if (!t) return '';
    var clone = t.cloneNode(true);
    var marks = clone.querySelectorAll ? clone.querySelectorAll('.step-n, .pipe-tag') : [];
    for (var i = 0; i < marks.length; i++) { try { marks[i].parentNode.removeChild(marks[i]); } catch (e) {} }
    return String(clone.textContent || '').replace(/\s+/g, ' ').trim();
  }

  function currentStepIndex(cards) {
    if (!cards || !cards.length) return -1;
    if (getModeKey() === 'pro') {
      for (var i = 0; i < cards.length; i++) {
        if (cards[i] && cards[i].classList && !cards[i].classList.contains('collapsed')) return i;
      }
      return 0;
    }
    return 0;
  }

  function syncStepNavActive() {
    var nav = byId('stepNav');
    if (!nav) return;
    var cards = activeCards();
    var idx = currentStepIndex(cards);
    var items = nav.querySelectorAll('.step-item');
    for (var i = 0; i < items.length; i++) {
      if (i === idx) items[i].setAttribute('aria-current', 'step');
      else items[i].removeAttribute('aria-current');
    }
  }

  function rebuildStepNav() {
    var nav = byId('stepNav');
    if (!nav) return;
    var cards = activeCards();
    var currentIdx = currentStepIndex(cards);
    if (currentIdx < 0) currentIdx = 0;
    var frag = document.createDocumentFragment();
    var cap = document.createElement('div');
    cap.className = 'sec-caption';
    cap.setAttribute('data-i18n-key', '任务');
    cap.textContent = trKey('任务', '任务');
    frag.appendChild(cap);
    if (!cards.length) {
      var empty = document.createElement('p');
      empty.className = 'hint-line step-empty';
      empty.textContent = trKey('未开始', '未开始');
      frag.appendChild(empty);
    }
    cards.forEach(function (card, i) {
      var btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'step-item';
      btn.setAttribute('data-step-idx', String(i));
      if (card.id) btn.setAttribute('data-step-id', card.id);
      if (i === currentIdx) btn.setAttribute('aria-current', 'step');
      var num = document.createElement('span');
      num.className = 'step-num mono';
      num.textContent = String(i + 1);
      var body = document.createElement('span');
      body.className = 'step-body';
      var title = document.createElement('span');
      title.className = 'step-title';
      title.textContent = cardTitle(card) || String(i + 1);
      body.appendChild(title);
      btn.appendChild(num);
      btn.appendChild(body);
      if (title.textContent) btn.title = title.textContent;
      frag.appendChild(btn);
    });
    nav.textContent = '';
    nav.appendChild(frag);
  }

  function focusStepCard(card) {
    if (!card) return;
    try {
      if (!card.hasAttribute('tabindex')) card.setAttribute('tabindex', '-1');
      if (typeof card.focus === 'function') {
        try { card.focus({ preventScroll: true }); } catch (e) { card.focus(); }
      }
    } catch (e) {}
  }

  function jumpToStep(btn) {
    if (!btn) return;
    var idx = Number(btn.getAttribute('data-step-idx'));
    var cards = activeCards();
    var card = cards[idx];
    var items = document.querySelectorAll('#stepNav .step-item');
    for (var i = 0; i < items.length; i++) items[i].removeAttribute('aria-current');
    btn.setAttribute('aria-current', 'step');
    if (card) {
      var mode = getModeKey();
      if (mode === 'pro' && card.id && typeof window.expandStep === 'function') {
        try { window.expandStep(card.id, true); } catch (e) {}
      } else if (card.scrollIntoView) {
        try { card.scrollIntoView({ behavior: 'smooth', block: 'start' }); } catch (e) { try { card.scrollIntoView(); } catch (e2) {} }
      }
      focusStepCard(card);
    }
    closeDrawer();
  }

  function closeDrawer() {
    var app = byId('app');
    if (!app) return;
    app.classList.remove('drawer');
    var btn = byId('secDrawerBtn');
    if (btn) btn.setAttribute('aria-expanded', 'false');
  }

  var autoRail = false;
  function applyResponsiveRail() {
    var nav = byId('navRail');
    if (!nav) return;
    var w = Number(window.innerWidth || 0);
    var stored = null;
    try { stored = window.localStorage ? window.localStorage.getItem('tela.ui.railCollapsed') : null; } catch (e) {}
    if (w > 0 && w <= 1279) {
      if (stored !== '0' && !nav.classList.contains('collapsed') && typeof window.setRailCollapsed === 'function') {
        window.setRailCollapsed(true, false);
        autoRail = true;
      }
    } else if (w > 1279 && autoRail && stored !== '1' && nav.classList.contains('collapsed') && typeof window.setRailCollapsed === 'function') {
      window.setRailCollapsed(false, false);
      autoRail = false;
    }
  }

  function bindMediaListener(fn) {
    try {
      var mq = window.matchMedia ? window.matchMedia('(prefers-color-scheme: dark)') : null;
      if (!mq) return null;
      if (typeof mq.addEventListener === 'function') { mq.addEventListener('change', fn); return function () { try { mq.removeEventListener('change', fn); } catch (e) {} }; }
      if (typeof mq.addListener === 'function') { mq.addListener(fn); return function () { try { mq.removeListener(fn); } catch (e) {} }; }
    } catch (e) {}
    return null;
  }

  function openPromptReuseImpl() {
    var mode = getModeKey();
    var sel = (mode === 'pro' ? '#proView ' : '#beginnerView ') + 'details.ph-fold';
    var all = document.querySelectorAll(sel);
    var target = null;
    for (var i = 0; i < all.length; i++) {
      var hiddenAncestor = all[i].closest('.hidden');
      if (!hiddenAncestor) { target = all[i]; break; }
    }
    if (!target) {
      try { if (typeof window.toast === 'function') window.toast(trKey('提示词复用', '提示词复用')); } catch (e) {}
      return;
    }
    target.open = true;
    try { if (target.scrollIntoView) target.scrollIntoView({ behavior: 'smooth', block: 'center' }); } catch (e) {}
    try { var sum = target.querySelector('summary'); if (sum && sum.focus) sum.focus(); } catch (e) {}
  }

  function makePromptReuseOpener() {
    return function precisionOpenPromptReuse() {
      var pending = null;
      try { if (typeof window.loadPromptBank === 'function') pending = window.loadPromptBank(); } catch (e) { pending = null; }
      if (pending && typeof pending.then === 'function') {
        pending.then(openPromptReuseImpl, openPromptReuseImpl);
      } else {
        openPromptReuseImpl();
      }
    };
  }

  hooks.onMount = function (ctx) {
    ctx = ctx || {};
    var signal = ctx.signal;
    var unsubs = [];

    placeStageHosts();
    syncTaskChrome();
    rebuildStepNav();
    syncThemeHint();
    syncHwPill(null);
    syncQueueBadge(null);

    // Prompt-reuse opener is a shell-scoped global (inline onclick); released in onCleanup on unmount/cleanup.
    var openPromptReuse = makePromptReuseOpener();
    window.precisionOpenPromptReuse = openPromptReuse;
    if (window.TelaShell && typeof window.TelaShell.onCleanup === 'function') {
      window.TelaShell.onCleanup(function () {
        if (window.precisionOpenPromptReuse === openPromptReuse) {
          try { delete window.precisionOpenPromptReuse; } catch (e) { try { window.precisionOpenPromptReuse = undefined; } catch (e2) {} }
        }
      });
    }

    // CTA mirror: core setSwapEngine/onSwapCkptChange rewrite #bCta/#pCta without events; observe them and re-derive
    // the localized CTA through core's getSwapCtaLabel()/state so #startBtnLabel/#resultStartLabel never go stale.
    var ctaObserver = null;
    if (typeof window.MutationObserver === 'function') {
      var bCtaEl = byId('bCta'), pCtaEl = byId('pCta');
      if (bCtaEl || pCtaEl) {
        ctaObserver = new window.MutationObserver(function () { syncCtaLabels(); });
        if (bCtaEl) ctaObserver.observe(bCtaEl, { childList: true, characterData: true, subtree: true });
        if (pCtaEl) ctaObserver.observe(pCtaEl, { childList: true, characterData: true, subtree: true });
        if (window.TelaShell && typeof window.TelaShell.onCleanup === 'function') {
          window.TelaShell.onCleanup(function () { try { ctaObserver.disconnect(); } catch (e) {} });
        }
      }
    }

    // Core events (unsubscribed through TelaShell.onCleanup on unmount / rollback).
    if (window.TelaApp && typeof window.TelaApp.on === 'function') {
      var sub = function (name, fn) { var off = window.TelaApp.on(name, fn); if (typeof off === 'function') unsubs.push(off); };
      sub('task-change', function () { syncTaskChrome(); rebuildStepNav(); });
      sub('mode-change', function () { syncTaskChrome(); rebuildStepNav(); });
      sub('theme-change', function () { syncThemeHint(); });
      sub('language-change', function () { syncTaskChrome(); rebuildStepNav(); syncThemeHint(); });
      sub('hw-update', function (payload) { syncHwPill(payload); });
      sub('queue-change', function (payload) { syncQueueBadge(payload); });
    }
    if (window.TelaShell && typeof window.TelaShell.onCleanup === 'function') {
      window.TelaShell.onCleanup(function () {
        for (var i = 0; i < unsubs.length; i++) { try { unsubs[i](); } catch (e) {} }
        unsubs.length = 0;
      });
    }

    // DOM listeners scoped to this mount via ctx.signal (aborted on unmount/rollback).
    var opts = signal ? { signal: signal } : undefined;
    var stepNav = byId('stepNav');
    if (stepNav && stepNav.addEventListener) {
      stepNav.addEventListener('click', function (e) {
        var b = e.target && e.target.closest ? e.target.closest('.step-item') : null;
        if (b) jumpToStep(b);
      }, opts);
    }
    var formPane = byId('formPane');
    if (formPane && formPane.addEventListener) {
      // Core collapses/expands pro cards on .pipe-hd click (and via #proRail buttons) without shell events;
      // sync after the core document-level click handler has run.
      formPane.addEventListener('click', function (e) {
        var trigger = e.target && e.target.closest ? e.target.closest('#proView .card > .pipe-hd, #proRail .rail-btn') : null;
        if (!trigger) return;
        window.setTimeout(syncStepNavActive, 0);
      }, opts);
    }
    var drawerBtn = byId('secDrawerBtn');
    if (drawerBtn && drawerBtn.addEventListener) {
      drawerBtn.addEventListener('click', function () {
        var app = byId('app');
        if (!app) return;
        var open = !app.classList.contains('drawer');
        app.classList.toggle('drawer', open);
        drawerBtn.setAttribute('aria-expanded', open ? 'true' : 'false');
      }, opts);
    }
    var removeMq = bindMediaListener(function () { syncThemeHint(); });
    if (removeMq && window.TelaShell && typeof window.TelaShell.onCleanup === 'function') {
      window.TelaShell.onCleanup(removeMq);
    }
    try {
      if (window.TelaShell && window.TelaShell.ready && typeof window.TelaShell.ready.then === 'function') {
        window.TelaShell.ready.then(function () { applyResponsiveRail(); });
      } else {
        applyResponsiveRail();
      }
    } catch (e) {}
    if (window.addEventListener) {
      window.addEventListener('resize', applyResponsiveRail, opts);
    }
  };

  hooks.onRestored = function () {
    // S2: onMount rebuilt the step nav while every pro card was still expanded; the runtime then
    // restored the .collapsed snapshot. Rebuild after restore so the current item is the real
    // expanded card (switch-out-back keeps the Pro highlight in sync).
    rebuildStepNav();
    syncStepNavActive();
  };

  hooks.onUnmount = function () {
    // Listeners are released by TelaShell.onCleanup / ctx.signal; nothing else to persist.
  };
})();
