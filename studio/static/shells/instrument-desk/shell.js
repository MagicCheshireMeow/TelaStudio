/* Tela Studio Instrument Desk shell controller (T8).
 * Owns shell-only rendering/interaction for the prototype Instrument Desk shell:
 * task chrome (title/description/CTA mirror), real recipe list (getRecipeView/applyRecipe),
 * real recent gallery (getGalleryView/selectGalleryByName), real readiness/preflight strip,
 * real queue/model/library counts, custom upward language menu (built from the native
 * #languageSelect.options source of truth), rail collapse/narrow expansion, and relocating the
 * real #begStageHost/#proStageHost nodes into the stage column. All business logic stays in
 * core/app-core.js; state is read through core queries/events and cleaned up via
 * TelaShell.onCleanup / ctx.signal. */
(function () {
  'use strict';
  var hooks = window.TelaShellHooks = window.TelaShellHooks || { skin: 'instrument-desk' };
  hooks.skin = 'instrument-desk';

  var TASKS = ['video', 'swap', 'image', 'upscale'];
  var TASK_META = {
    swap: { nameKey: 'tab.swap', nameFallback: '视频换人', desc: '上传角色图与原视频' },
    video: { nameKey: 'tab.video', nameFallback: '视频生成', desc: '不传图就是纯文字生成有声视频' },
    image: { nameKey: 'tab.image', nameFallback: '超清生图', desc: '商业级超清大图' },
    upscale: { nameKey: 'tab.upscale', nameFallback: '高清超分', desc: '视频与图像高清超分' }
  };

  function byId(id) { try { return document.getElementById(id); } catch (e) { return null; } }
  function appCall(name) {
    try { if (window.TelaApp && typeof window.TelaApp[name] === 'function') return window.TelaApp[name](); } catch (e) {}
    return null;
  }
  function callGlobal(name, args) {
    try {
      if (typeof window[name] === 'function') return window[name].apply(window, args || []);
    } catch (e) {}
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
  function clearNode(el) { while (el && el.firstChild) el.removeChild(el.firstChild); }
  function round1(n) { return Math.round(Number(n) * 10) / 10; }
  function svgIcon(pathD, extraClass) {
    var ns = 'http://www.w3.org/2000/svg';
    var svg = document.createElementNS(ns, 'svg');
    svg.setAttribute('class', 'ic' + (extraClass ? ' ' + extraClass : ''));
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('fill', 'none');
    svg.setAttribute('stroke', 'currentColor');
    svg.setAttribute('stroke-width', '2');
    svg.setAttribute('stroke-linecap', 'round');
    svg.setAttribute('stroke-linejoin', 'round');
    svg.setAttribute('aria-hidden', 'true');
    var p = document.createElementNS(ns, 'path');
    p.setAttribute('d', pathD);
    svg.appendChild(p);
    return svg;
  }

  /* ================= stage hosts / task chrome / CTA ================= */
  function placeStageHosts() {
    var host = byId('idStageHost');
    if (!host) return;
    ['begStageHost', 'proStageHost'].forEach(function (id) {
      var node = byId(id);
      if (node && node.parentNode !== host) host.appendChild(node);
    });
  }

  function syncCtaLabels() {
    var task = getTaskKey();
    setText(byId('startBtnLabel'), trSource(ctaSource(task)));
  }

  function syncTaskChrome() {
    var task = getTaskKey();
    var mode = getModeKey();
    var meta = TASK_META[task] || TASK_META.video;
    var name = trKey(meta.nameKey, meta.nameFallback);
    setText(byId('idTaskTitle'), name);
    setText(byId('crumbTask'), name);
    setText(byId('idTaskDesc'), trSource(meta.desc));
    setText(byId('idTaskTag'), mode === 'pro' ? 'PRO · PIPELINE' : 'BEGINNER · 3 STEPS');
    syncCtaLabels();
    TASKS.forEach(function (k) {
      var tab = byId('tab-' + k);
      if (!tab) return;
      tab.classList.toggle('active', k === task);
      if (k === task) tab.setAttribute('aria-current', 'true');
      else tab.removeAttribute('aria-current');
    });
    var bBeg = byId('btn-beg'), bPro = byId('btn-pro');
    if (bBeg) { bBeg.classList.toggle('active', mode === 'beginner'); bBeg.setAttribute('aria-checked', mode === 'beginner' ? 'true' : 'false'); }
    if (bPro) { bPro.classList.toggle('active', mode === 'pro'); bPro.setAttribute('aria-checked', mode === 'pro' ? 'true' : 'false'); }
    var expandTool = byId('idToolExpand');
    if (expandTool) {
      var noPrompt = task === 'upscale';
      expandTool.hidden = noPrompt;
      expandTool.disabled = noPrompt;
      expandTool.classList.toggle('hidden', noPrompt);
      expandTool.setAttribute('aria-disabled', noPrompt ? 'true' : 'false');
    }
  }

  /* ================= readiness / preflight / counts ================= */
  function syncReady() {
    var m = callGlobal('getModelSummary', []);
    var ready = m ? m.ready : null;
    var text = ready === true ? trKey('已就绪', '已就绪') : (ready === false ? trKey('模型未就绪', '模型未就绪') : trKey('检查中', '检查中'));
    setText(byId('idReadyText'), text);
    var dot = byId('idReadyDot');
    if (dot) {
      dot.classList.toggle('ok', ready === true);
      dot.classList.toggle('err', ready === false);
      dot.classList.remove('tung');
    }
    var countEl = byId('idNavModelCount');
    if (countEl) {
      var installed = m && typeof m.installed === 'number' ? m.installed : 0;
      if (installed > 0) {
        setText(countEl, String(installed));
        countEl.hidden = false;
      } else {
        setText(countEl, '');
        countEl.hidden = true;
      }
    }
  }

  function syncPreflight() {
    var box = byId('idPreflight');
    if (!box) return;
    var m = callGlobal('getModelSummary', []);
    var hw = callGlobal('getHardwareSummary', []);
    var ready = m ? m.ready : null;
    var readyText = ready === true ? trKey('已就绪', '已就绪') : (ready === false ? trKey('模型未就绪', '模型未就绪') : trKey('检查中', '检查中'));
    var parts = [];
    parts.push({ dot: ready === true ? 'ok' : (ready === false ? 'err' : ''), text: readyText });
    parts.push({ text: m ? (String(m.installed != null ? m.installed : 0) + '/' + String(m.total != null ? m.total : 0)) : '--' });
    if (hw && hw.gpuOk) {
      var name = String(hw.gpuName || '').trim() || 'GPU';
      var mem = '';
      if (hw.vramUsedGb != null && hw.vramTotalGb != null) mem = round1(hw.vramUsedGb) + '/' + round1(hw.vramTotalGb) + 'G';
      else if (hw.vramTotalGb != null) mem = round1(hw.vramTotalGb) + 'G';
      parts.push({ text: name + (mem ? ' · ' + mem : '') });
    } else {
      parts.push({ text: '--' });
    }
    if (m && m.modelSource) parts.push({ text: String(m.modelSource) });
    var sig = parts.map(function (p) { return (p.dot || '') + ':' + p.text; }).join('|');
    if (box.getAttribute('data-preflight-sig') === sig && box.firstChild) return;
    box.setAttribute('data-preflight-sig', sig);
    clearNode(box);
    parts.forEach(function (part, i) {
      if (i > 0) box.appendChild(document.createElement('i'));
      var span = document.createElement('span');
      if (part.dot) {
        var dot = document.createElement('i');
        dot.className = 'dot ' + part.dot;
        span.appendChild(dot);
      }
      span.appendChild(document.createTextNode(part.text));
      box.appendChild(span);
    });
  }

  function syncQueueBadge(payload) {
    var badge = byId('taskDrawerBadge');
    if (!badge) return;
    var counts = payload && payload.counts;
    var n = counts && typeof counts.badge === 'number' ? counts.badge : null;
    if (n == null) {
      var q = callGlobal('getQueueSummary', []);
      if (q && q.counts && typeof q.counts.badge === 'number') n = q.counts.badge;
    }
    if (n == null) return;
    setText(badge, String(n));
    badge.classList.toggle('idle', n === 0);
    badge.classList.toggle('live', n > 0);
  }

  function syncProductionBoard() {
    var s = callGlobal('getProductionSummary', []) || {};
    setText(byId('idProdShots'), String(Number(s.shots) || 0));
    setText(byId('idProdClips'), String(Number(s.readyClips) || 0));
    setText(byId('idProdRefs'), String(Number(s.refs) || 0));
    setText(byId('idProdQueue'), String(Number(s.queueBadge) || 0));
    var concatBtn = byId('idProdConcat');
    if (concatBtn) concatBtn.disabled = (Number(s.readyClips) || 0) < 2;
  }

  /* ================= recipes (real recipes state) ================= */
  function syncRecipes() {
    var list = byId('idRecipeList');
    if (!list) return;
    var view = callGlobal('getRecipeView', []) || { items: [], activeRecipeId: '' };
    var items = Array.isArray(view.items) ? view.items : [];
    clearNode(list);
    if (!items.length) {
      var empty = document.createElement('p');
      empty.className = 'ctx-empty';
      empty.setAttribute('data-i18n-skip', '');
      empty.textContent = trKey('暂无配方', '暂无配方');
      list.appendChild(empty);
      return;
    }
    items.forEach(function (item) {
      var btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'recipe' + (item.id && item.id === view.activeRecipeId ? ' active' : '');
      btn.setAttribute('data-recipe-id', String(item.id || ''));
      btn.setAttribute('data-i18n-skip', '');
      if (item.desc) btn.title = item.desc;
      var b = document.createElement('b');
      b.textContent = String(item.shortName || item.name || item.id || '');
      var sub = document.createElement('span');
      sub.textContent = String(item.shortSub || item.badge || item.desc || (item.comfy ? 'ComfyUI' : (item.builtin ? 'builtin' : 'custom')));
      btn.appendChild(b);
      btn.appendChild(sub);
      list.appendChild(btn);
    });
  }

  /* ================= recent gallery (real galleryItems) ================= */
  function syncLibraryCount(counts) {
    var el = byId('idNavLibraryCount');
    if (!el) return;
    var n = counts && typeof counts.all === 'number' ? counts.all : null;
    if (n == null) {
      var c = callGlobal('getGalleryCounts', []);
      n = c && typeof c.all === 'number' ? c.all : 0;
    }
    if (n > 0) { setText(el, String(n)); el.hidden = false; }
    else { setText(el, ''); el.hidden = true; }
  }

  function syncGallery() {
    var box = byId('idRecents');
    var empty = byId('idRecentEmpty');
    if (!box) return;
    var view = callGlobal('getGalleryView', [{ pageSize: 4 }]) || { items: [], counts: { all: 0 } };
    var items = Array.isArray(view.items) ? view.items : [];
    clearNode(box);
    if (empty) empty.classList.toggle('hidden', items.length > 0);
    items.forEach(function (item) {
      var btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'rthumb';
      btn.setAttribute('data-i18n-skip', '');
      btn.setAttribute('data-rel', String(item.rel || item.name || ''));
      btn.title = String(item.name || item.rel || '');
      var src = item.thumb_url || item.url || '';
      if (src) {
        var img = document.createElement('img');
        img.src = String(src);
        img.alt = '';
        img.draggable = false;
        btn.appendChild(img);
      } else {
        var ph = document.createElement('span');
        ph.className = 'ph';
        btn.appendChild(ph);
      }
      var lbl = document.createElement('span');
      lbl.textContent = String(item.kind || 'media').toUpperCase() + ' · ' + String(item.name || item.rel || '');
      btn.appendChild(lbl);
      box.appendChild(btn);
    });
    syncLibraryCount(view.counts);
  }

  /* ================= workbench asset center (#view-assets) ================= */
  var assetTab = 'works';
  var assetWorkFilter = { kind: 'all', starred: false, search: '', sort: 'newest', page: 1, pageSize: 12 };
  var assetRefFilter = { category: 'all', media_type: 'all', search: '' };
  var assetPromptFilter = { scope: 'all', kind: 'all', search: '' };
  // 多选集合（按分类）：works=kind::rel；refs=id；prompts=scope::id。
  var assetSel = { works: {}, refs: {}, prompts: {} };

  function assetWorkKey(g) { return String((g && g.kind) || '') + '::' + String((g && (g.rel || g.name)) || ''); }
  function assetPromptKey(it) { return String(it && it.source === 'temp' ? 'temp' : 'saved') + '::' + String((it && it.id) || ''); }
  function assetWorkViewItems() {
    var view = callGlobal('getGalleryView', [{ kind: assetWorkFilter.kind, starred: assetWorkFilter.starred, search: assetWorkFilter.search, sort: assetWorkFilter.sort, page: assetWorkFilter.page, pageSize: assetWorkFilter.pageSize }]);
    return (view && Array.isArray(view.items)) ? view.items : [];
  }
  function assetRefViewItems() {
    var view = callGlobal('getWorkbenchAssetRefsView', [{ category: assetRefFilter.category, media_type: assetRefFilter.media_type, search: assetRefFilter.search }]);
    return (view && Array.isArray(view.items)) ? view.items : [];
  }
  function assetPromptViewItems() {
    var view = callGlobal('getPromptLibraryView', [{ scope: assetPromptFilter.scope, kind: assetPromptFilter.kind, search: assetPromptFilter.search }]);
    return (view && Array.isArray(view.items)) ? view.items.slice(0, 120) : [];
  }
  function syncAssetBulkUi(kind) {
    var ids = {
      works: { all: 'assetWorkSelectAll', count: 'assetWorkSelCount', del: 'assetWorksBatchDelete', clear: 'assetWorksClearAll' },
      refs: { all: 'assetRefSelectAll', count: 'assetRefSelCount', del: 'assetRefsBatchDelete', clear: 'assetRefsClearAll' },
      prompts: { all: 'assetPromptSelectAll', count: 'assetPromptSelCount', del: 'assetPromptsBatchDelete', clear: 'assetPromptsClearAll' }
    }[kind];
    if (!ids) return;
    var selMap = assetSel[kind] || {};
    var n = Object.keys(selMap).length;
    var cnt = byId(ids.count);
    if (cnt) cnt.textContent = trSource('已选') + ' ' + n + ' ' + trSource('项');
    var delBtn = byId(ids.del);
    if (delBtn) delBtn.disabled = n === 0;
    var keys = [];
    var total = 0;
    if (kind === 'works') {
      keys = assetWorkViewItems().map(assetWorkKey);
      total = Number((callGlobal('getGalleryCounts', []) || {}).all) || 0;
    } else if (kind === 'refs') {
      keys = assetRefViewItems().map(function (it) { return String(it.id); });
      var rv = callGlobal('getWorkbenchAssetRefsView', [{}]) || {};
      total = Number((rv.counts && rv.counts.all) || rv.total) || 0;
    } else {
      keys = assetPromptViewItems().map(assetPromptKey);
      total = Number((callGlobal('getPromptLibraryCounts', []) || {}).all) || 0;
    }
    var clearBtn = byId(ids.clear);
    if (clearBtn) clearBtn.disabled = total === 0;
    var all = byId(ids.all);
    if (all) {
      var picked = 0;
      keys.forEach(function (k) { if (selMap[k]) picked++; });
      all.disabled = keys.length === 0;
      all.checked = keys.length > 0 && picked === keys.length;
      all.indeterminate = picked > 0 && picked < keys.length;
    }
  }
  function toggleAssetSelectAll(kind, on) {
    var keys = kind === 'works' ? assetWorkViewItems().map(assetWorkKey)
      : (kind === 'refs' ? assetRefViewItems().map(function (it) { return String(it.id); })
        : assetPromptViewItems().map(assetPromptKey));
    keys.forEach(function (k) { if (on) assetSel[kind][k] = true; else delete assetSel[kind][k]; });
    if (kind === 'works') renderAssetWorks();
    else if (kind === 'refs') renderAssetRefs();
    else renderAssetPrompts();
    syncAssetBulkUi(kind);
  }

  function escHtml(v) {
    return String(v == null ? '' : v).replace(/[&<>"']/g, function (c) {
      return ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c];
    });
  }
  function showWorkbenchAssets(show) {
    var studio = byId('view-studio');
    var assets = byId('view-assets');
    if (!assets) return;
    if (studio) studio.classList.toggle('hidden', !!show);
    assets.classList.toggle('hidden', !show);
    var ctx = byId('ctx');
    if (ctx) ctx.classList.toggle('ctx-asset-mode', !!show);
    var assetNav = byId('assetNav');
    if (assetNav) assetNav.hidden = !show;
    if (show) {
      var sc = byId('appScroll');
      if (sc) sc.scrollTop = 0;
      syncAssets();
    }
  }
  function syncAssetCounts() {
    var o = callGlobal('getWorkbenchAssetOverview', []) || {};
    var works = o.works || {}, refs = o.refs || {}, prompts = o.prompts || {}, models = o.models || {}, recipes = o.recipes || {};
    setText(byId('assetCountWorks'), String(Number(works.all) || 0));
    setText(byId('assetCountRefs'), String(Number(refs.all) || 0));
    setText(byId('assetCountPrompts'), String(Number(prompts.all) || 0));
    setText(byId('assetCountModels'), String((Number(models.installed) || 0) + (Number(models.refmodCount) || 0) + (Number(recipes.all) || 0)));
  }
  // P-6: skip DOM replacement when the rendered markup is byte-identical (repeated event pushes
  // and poll refreshes otherwise rebuild hidden panels, replacing and reloading <video> nodes).
  function setHtmlCached(el, html) {
    if (!el) return;
    var next = html || '';
    if (el.__telaHtmlCache === next && !(next && el.childElementCount === 0)) return;
    el.__telaHtmlCache = next;
    if (next) el.innerHTML = next;
    else clearNode(el);
  }
  function renderAssetWorks() {
    var box = byId('assetWorksGrid');
    if (!box) return;
    var view = callGlobal('getGalleryView', [{
      kind: assetWorkFilter.kind,
      starred: assetWorkFilter.starred,
      search: assetWorkFilter.search,
      sort: assetWorkFilter.sort,
      page: assetWorkFilter.page,
      pageSize: assetWorkFilter.pageSize,
    }]) || { items: [], total: 0, page: 1, totalPages: 1, pageSize: assetWorkFilter.pageSize };
    assetWorkFilter.page = Number(view.page) || 1;
    var items = Array.isArray(view.items) ? view.items : [];
    var empty = byId('assetWorksEmpty');
    if (empty) empty.classList.toggle('hidden', items.length > 0);
    var meta = byId('assetWorkMeta');
    if (meta) meta.textContent = String(view.total || 0) + ' / ' + String(view.totalPages || 1);
    var pager = byId('assetWorksPager');
    if (pager) pager.classList.toggle('hidden', !(Number(view.total) > Number(view.pageSize || assetWorkFilter.pageSize)));
    var prev = byId('assetWorksPrev');
    if (prev) prev.disabled = assetWorkFilter.page <= 1;
    var next = byId('assetWorksNext');
    if (next) next.disabled = assetWorkFilter.page >= (Number(view.totalPages) || 1);
    var pageInfo = byId('assetWorksPageInfo');
    if (pageInfo) pageInfo.textContent = String(assetWorkFilter.page) + ' / ' + String(view.totalPages || 1);
    syncAssetBulkUi('works');
    if (!items.length) { setHtmlCached(box, ''); return; }
    var kindLabels = { video: trSource('视频生成'), swap: trSource('视频换人'), image: trSource('超清生图'), upscale: trSource('高清超分') };
    setHtmlCached(box, items.map(function (g) {
      var key = String(g.rel || g.name || '');
      var sKey = String(g.kind || '') + '::' + key;
      var checked = !!assetSel.works[sKey];
      var displayName = String(g.name || key);
      var kind = String(g.kind || '');
      var kindLabel = kindLabels[kind] || kind;
      var isImg = kind === 'image' || (kind === 'upscale' && /\.(png|jpe?g|webp)$/i.test(g.name || g.url || ''));
      var thumbUrl = String(g.thumb_url || '').trim();
      var media = isImg
        ? '<img src="' + escHtml(thumbUrl || g.url || '') + '" alt="" loading="lazy" />'
        : (thumbUrl
          ? '<img src="' + escHtml(thumbUrl) + '" alt="" loading="lazy" />'
          : '<video src="' + escHtml(g.url || '') + '" muted preload="metadata"></video>');
      var starLabel = g.starred ? trSource('取消收藏') : trSource('收藏');
      return '<article class="asset-work-card' + (checked ? ' selected' : '') + '" data-i18n-skip data-rel="' + escHtml(key) + '">' +
        '<label class="asset-pick-check" title="' + escHtml(trSource('选择')) + '"><input type="checkbox" data-asset-check="works" data-selkey="' + escHtml(sKey) + '"' + (checked ? ' checked' : '') + ' /><span class="sr-only">' + escHtml(trSource('选择')) + '</span></label>' +
        '<div class="asset-work-th">' + media + '<span class="asset-work-kind">' + escHtml(kindLabel) + '</span></div>' +
        '<div class="asset-work-body">' +
        '<div class="asset-work-name" title="' + escHtml(g.path || key) + '">' + escHtml(displayName) + '</div>' +
        '<div class="asset-work-sub"><span>' + escHtml(g.time_str || '') + '</span><span>' + (g.starred ? '★' : '') + '</span></div>' +
        '<div class="asset-work-actions">' +
        '<button type="button" class="asset-mini-btn primary" data-asset-act="open-work" data-rel="' + escHtml(key) + '">' + escHtml(trSource('在创作台打开')) + '</button>' +
        '<button type="button" class="asset-mini-btn" data-asset-act="star-work" data-kind="' + escHtml(kind) + '" data-rel="' + escHtml(key) + '">' + escHtml(starLabel) + '</button>' +
        '<button type="button" class="asset-mini-btn danger" data-asset-act="delete-work" data-kind="' + escHtml(kind) + '" data-name="' + escHtml(g.name || key) + '" data-rel="' + escHtml(key) + '">' + escHtml(trSource('删除')) + '</button>' +
        '</div></div></article>';
    }).join(''));
  }
  function assetRefCategoryOptions(selected) {
    var cats = ['character', 'scene', 'prop', 'other'];
    var labels = { character: trSource('角色'), scene: trSource('场景'), prop: trSource('道具'), other: trSource('其他') };
    return cats.map(function (c) {
      return '<option value="' + c + '"' + (selected === c ? ' selected' : '') + '>' + escHtml(labels[c]) + '</option>';
    }).join('');
  }
  function renderAssetRefs() {
    var box = byId('assetRefsGrid');
    if (!box) return;
    var view = callGlobal('getWorkbenchAssetRefsView', [{ category: assetRefFilter.category, media_type: assetRefFilter.media_type, search: assetRefFilter.search }]) || { items: [], total: 0, counts: {} };
    var items = Array.isArray(view.items) ? view.items : [];
    var empty = byId('assetRefsEmpty');
    if (empty) empty.classList.toggle('hidden', items.length > 0);
    var meta = byId('assetRefMeta');
    if (meta) meta.textContent = String(view.total || 0) + ' / ' + String((view.counts && view.counts.inStoryboard) || 0);
    syncAssetBulkUi('refs');
    if (!items.length) { setHtmlCached(box, ''); return; }
    setHtmlCached(box, items.map(function (it) {
      var used = !!it.inStoryboard;
      var sKey = String(it.id);
      var checked = !!assetSel.refs[sKey];
      var mt = ['image', 'video', 'audio', 'file'].indexOf(it.media_type) >= 0 ? it.media_type : 'image';
      var mtLabel = trSource(mt === 'video' ? '视频' : (mt === 'audio' ? '音频' : (mt === 'file' ? '潜空间片段' : '图片')));
      var thumbInner;
      if (mt === 'video') {
        var videoPoster = String(it.thumb_url || '').trim();
        thumbInner = videoPoster
          ? '<img src="' + escHtml(videoPoster) + '" alt="" loading="lazy" />'
          : '<video src="' + escHtml(it.url || '') + '" muted playsinline preload="metadata"></video>';
      } else if (mt === 'audio') {
        thumbInner = '<div class="asset-ref-th-audio" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg></div>';
      } else if (mt === 'file') {
        thumbInner = '<div class="asset-ref-th-audio" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/></svg></div>';
      } else {
        thumbInner = '<img src="' + escHtml(it.url || '') + '" alt="" loading="lazy" />';
      }
      var thumb = '<div class="asset-ref-th"><div class="asset-ref-th-media">' + thumbInner + '</div><span class="asset-ref-badge">' + escHtml(mtLabel) + '</span></div>';
      return '<article class="asset-ref-card' + (checked ? ' selected' : '') + '" data-i18n-skip data-ref-id="' + escHtml(it.id) + '" data-ref-media="' + escHtml(mt) + '">' +
        '<label class="asset-pick-check" title="' + escHtml(trSource('选择')) + '"><input type="checkbox" data-asset-check="refs" data-selkey="' + escHtml(sKey) + '"' + (checked ? ' checked' : '') + ' /><span class="sr-only">' + escHtml(trSource('选择')) + '</span></label>' +
        thumb +
        '<div class="asset-ref-body">' +
        '<div class="asset-ref-head"><b class="asset-ref-name" title="' + escHtml(it.name) + '">' + escHtml(it.name) + '</b>' +
        '<button type="button" class="asset-mini-btn danger" data-asset-act="delete-ref" data-id="' + escHtml(it.id) + '">' + escHtml(trSource('删除')) + '</button></div>' +
        '<div class="asset-ref-cat"><select data-asset-ref-cat="' + escHtml(it.id) + '" title="' + escHtml(trSource('参考素材分类')) + '">' + assetRefCategoryOptions(it.category) + '</select>' +
        '<span class="asset-ref-used' + (used ? ' on' : '') + '">' + escHtml(used ? trSource('已在全局参考图') : trSource('未加入全局参考')) + '</span></div>' +
        '<input type="text" class="asset-ref-note" data-asset-ref-note="' + escHtml(it.id) + '" value="' + escHtml(it.note || '') + '" placeholder="' + escHtml(trSource('备注（可选）')) + '" />' +
        '<div class="asset-ref-actions">' + (mt === 'file' ? '' : '<button type="button" class="asset-mini-btn primary" data-asset-act="apply-ref" data-id="' + escHtml(it.id) + '"' + (used ? ' disabled' : '') + '>' + escHtml(trSource('设为全局参考')) + '</button>') + '</div>' +
        '</div></article>';
    }).join(''));
  }
  function renderAssetPrompts() {
    var box = byId('assetPromptsList');
    if (!box) return;
    var view = callGlobal('getPromptLibraryView', [{ scope: assetPromptFilter.scope, kind: assetPromptFilter.kind, search: assetPromptFilter.search }]) || { items: [], total: 0 };
    var items = Array.isArray(view.items) ? view.items : [];
    var empty = byId('assetPromptsEmpty');
    if (empty) empty.classList.toggle('hidden', items.length > 0);
    var meta = byId('assetPromptMeta');
    if (meta) meta.textContent = String(view.total || 0);
    syncAssetBulkUi('prompts');
    if (!items.length) { setHtmlCached(box, ''); return; }
    var kindLabels = { video: trSource('视频生成'), swap: trSource('视频换人'), image: trSource('超清生图') };
    setHtmlCached(box, items.slice(0, 120).map(function (it) {
      var scope = it.source === 'temp' ? 'temp' : 'saved';
      var kind = String(it.kind || '');
      var sKey = scope + '::' + String(it.id || '');
      var checked = !!assetSel.prompts[sKey];
      return '<div class="asset-prompt-row' + (checked ? ' selected' : '') + '" data-i18n-skip>' +
        '<label class="asset-pick-check" title="' + escHtml(trSource('选择')) + '"><input type="checkbox" data-asset-check="prompts" data-selkey="' + escHtml(sKey) + '"' + (checked ? ' checked' : '') + ' /><span class="sr-only">' + escHtml(trSource('选择')) + '</span></label>' +
        '<span class="asset-prompt-kind">' + escHtml(kindLabels[kind] || kind) + '</span>' +
        '<div class="asset-prompt-text" title="' + escHtml(it.text || '') + '">' +
        (it.title && it.title !== it.text ? '<span class="asset-prompt-title">' + escHtml(it.title) + '</span>' : '') +
        escHtml(it.text || '') + '</div>' +
        '<div class="asset-prompt-ops">' +
        '<button type="button" class="asset-mini-btn primary" data-asset-act="use-prompt" data-scope="' + scope + '" data-id="' + escHtml(it.id) + '">' + escHtml(trSource('填入创作台')) + '</button>' +
        '<button type="button" class="asset-mini-btn danger" data-asset-act="delete-prompt" data-scope="' + scope + '" data-id="' + escHtml(it.id) + '">' + escHtml(trSource('删除')) + '</button>' +
        '</div></div>';
    }).join(''));
  }
  function fillAssetList(id, rows, fmt, emptyText) {
    var box = byId(id);
    if (!box) return;
    var arr = Array.isArray(rows) ? rows : [];
    if (!arr.length) {
      setHtmlCached(box, '<div class="asset-list-empty" data-i18n-skip>' + escHtml(emptyText) + '</div>');
      return;
    }
    setHtmlCached(box, arr.map(function (x) {
      return '<div class="asset-list-row" data-i18n-skip><span>' + escHtml(fmt(x)) + '</span></div>';
    }).join(''));
  }
  function renderAssetModels() {
    var view = callGlobal('getWorkbenchModelsView', []) || {};
    var stats = byId('assetModelStats');
    if (stats) {
      var m = view.model || {};
      var readyText = m.ready === true ? trSource('已就绪') : (m.ready === false ? trSource('未就绪') : '--');
      var tiles = [
        [m.installed != null ? m.installed : 0, trSource('已装模型')],
        [readyText, trSource('运行就绪')],
        [(view.refmods || []).length, trSource('RefMod')],
        [(view.recipes || []).length, trSource('配方')],
      ];
      setHtmlCached(stats, tiles.map(function (x) {
        return '<div data-i18n-skip><b>' + escHtml(String(x[0])) + '</b><span>' + escHtml(String(x[1])) + '</span></div>';
      }).join(''));
    }
    fillAssetList('assetDitList', view.dits, function (x) { return [x.name, x.precision || x.role].filter(Boolean).join(' · '); }, trSource('暂无已装底座模型'));
    fillAssetList('assetLoraList', view.loras, function (x) { return [x.name, x.role || x.precision].filter(Boolean).join(' · '); }, trSource('暂无已装 LoRA'));
    fillAssetList('assetRefmodList', view.refmods, function (x) { return x.name + (x.sizeMb != null ? ' · ' + x.sizeMb + ' MB' : ''); }, trSource('暂无 RefMod，可在 RefMod 模块中编译'));
    var recBox = byId('assetRecipesList');
    if (recBox) {
      var recs = Array.isArray(view.recipes) ? view.recipes : [];
      if (!recs.length) {
        setHtmlCached(recBox, '<div class="asset-list-empty" data-i18n-skip>' + escHtml(trSource('暂无画质配方')) + '</div>');
      } else {
        setHtmlCached(recBox, recs.map(function (r) {
          return '<div class="asset-list-row" data-i18n-skip><span>' + escHtml(r.shortName || r.name || r.id) + '</span>' +
            '<button type="button" class="asset-mini-btn" data-asset-act="apply-recipe" data-id="' + escHtml(r.id) + '">' + escHtml(trSource('应用')) + '</button></div>';
        }).join(''));
      }
    }
  }
  function syncAssets() {
    if (!byId('view-assets')) return;
    syncAssetCounts();
    var tabs = ['works', 'refs', 'prompts', 'models'];
    tabs.forEach(function (t) {
      var cap = t.charAt(0).toUpperCase() + t.slice(1);
      var active = t === assetTab;
      var btn = byId('assetTab' + cap);
      if (btn) {
        btn.classList.toggle('active', active);
        if (active) btn.setAttribute('aria-current', 'true');
        else btn.removeAttribute('aria-current');
      }
      var panel = byId('assetPanel' + cap);
      if (panel) panel.classList.toggle('hidden', !active);
    });
    // P-6: render only the visible panel; hidden panels (and their <video> elements) are refreshed
    // lazily when the user switches tabs.
    if (assetTab === 'refs') renderAssetRefs();
    else if (assetTab === 'prompts') renderAssetPrompts();
    else if (assetTab === 'models') renderAssetModels();
    else renderAssetWorks();
    if (assetTab !== 'models') syncAssetBulkUi(assetTab);
  }
  function afterAsync(fn) {
    try {
      var p = typeof window[fn] === 'function' ? window[fn]() : null;
      if (p && typeof p.then === 'function') p.then(syncAssets, syncAssets);
      else syncAssets();
    } catch (e) { syncAssets(); }
  }
  async function onAssetClick(e) {
    var target = e.target;
    if (!target || !target.closest) return;
    var tab = target.closest('[data-asset-tab]');
    if (tab) {
      assetTab = String(tab.getAttribute('data-asset-tab') || 'works');
      syncAssets();
      return;
    }
    var el = target.closest('[data-asset-act]');
    if (!el) return;
    var act = el.getAttribute('data-asset-act');
    var id = el.getAttribute('data-id') || '';
    if (act === 'back-studio') {
      showWorkbenchAssets(false);
      setActiveNav('studio');
      return;
    }
    if (act === 'open-dir') {
      if (typeof window.openOutputFolder === 'function') window.openOutputFolder();
      return;
    }
    if (act === 'works-batch-delete') {
      var wKeys = Object.keys(assetSel.works);
      if (!wKeys.length) return;
      var wItems = wKeys.map(function (k) { var i = k.indexOf('::'); return { kind: k.slice(0, i), rel: k.slice(i + 2) }; });
      var wp = callGlobal('deleteGalleryBatch', [wItems]);
      if (wp && typeof wp.then === 'function') {
        wp.then(function (res) {
          if (res && res.ok) {
            var wFailed = Array.isArray(res.failed) ? res.failed : [];
            if (!wFailed.length) assetSel.works = {};
            else {
              var keep = {};
              wFailed.forEach(function (f) { keep[String((f && f.kind) || '') + '::' + String((f && (f.rel || f.name)) || '')] = true; });
              assetSel.works = keep;
            }
          }
          syncAssets();
        }, syncAssets);
      }
      return;
    }
    if (act === 'works-clear-all') {
      var wc = callGlobal('clearGalleryWorks', ['']);
      if (wc && typeof wc.then === 'function') {
        wc.then(function (res) { if (res && res.ok) assetSel.works = {}; syncAssets(); }, syncAssets);
      }
      return;
    }
    if (act === 'refs-batch-delete') {
      var rIds = Object.keys(assetSel.refs);
      if (!rIds.length) return;
      if (typeof window.appConfirm === 'function'
        && !(await window.appConfirm(trSource('确定删除选中的参考素材？'), { confirmText: trSource('删除'), title: trSource('请确认'), danger: true }))) return;
      callGlobal('removeWorkbenchAssetRefs', [rIds]);
      assetSel.refs = {};
      syncAssets();
      syncProductionBoard();
      return;
    }
    if (act === 'refs-clear-all') {
      if (typeof window.appConfirm === 'function'
        && !(await window.appConfirm(trSource('确定一键清空全部参考素材？'), { confirmText: trSource('一键清空'), title: trSource('请确认'), danger: true }))) return;
      callGlobal('clearWorkbenchAssetRefs', []);
      assetSel.refs = {};
      syncAssets();
      syncProductionBoard();
      return;
    }
    if (act === 'prompts-batch-delete') {
      var pKeys = Object.keys(assetSel.prompts);
      if (!pKeys.length) return;
      var pItems = pKeys.map(function (k) { var i = k.indexOf('::'); return { scope: k.slice(0, i), id: k.slice(i + 2) }; });
      var pp = callGlobal('deletePromptEntries', [pItems]);
      if (pp && typeof pp.then === 'function') {
        pp.then(function (res) {
          if (res && res.ok) {
            var pFailed = Array.isArray(res.failed) ? res.failed : [];
            if (!pFailed.length) assetSel.prompts = {};
            else {
              var pKeep = {};
              pFailed.forEach(function (f) { pKeep[String((f && f.scope) === 'temp' ? 'temp' : 'saved') + '::' + String((f && f.id) || '')] = true; });
              assetSel.prompts = pKeep;
            }
          }
          syncAssets();
        }, syncAssets);
      }
      return;
    }
    if (act === 'prompts-clear-all') {
      var pcl = callGlobal('clearPromptLibrary', ['all']);
      if (pcl && typeof pcl.then === 'function') {
        pcl.then(function (res) { if (res && res.ok) assetSel.prompts = {}; syncAssets(); }, syncAssets);
      }
      return;
    }
    if (act === 'work-refresh') { afterAsync('loadGallery'); return; }
    if (act === 'works-prev') {
      assetWorkFilter.page = Math.max(1, assetWorkFilter.page - 1);
      renderAssetWorks();
      return;
    }
    if (act === 'works-next') {
      assetWorkFilter.page = assetWorkFilter.page + 1;
      renderAssetWorks();
      return;
    }
    if (act === 'open-work') {
      var rel = el.getAttribute('data-rel') || '';
      if (rel && typeof window.selectGalleryByName === 'function') window.selectGalleryByName(rel);
      showWorkbenchAssets(false);
      setActiveNav('studio');
      return;
    }
    if (act === 'star-work') {
      var kind = el.getAttribute('data-kind') || '';
      var srel = el.getAttribute('data-rel') || '';
      var sp = callGlobal('toggleGalleryStar', [kind, srel]);
      if (sp && typeof sp.then === 'function') sp.then(syncAssets, syncAssets);
      return;
    }
    if (act === 'delete-work') {
      var dkind = el.getAttribute('data-kind') || '';
      var dname = el.getAttribute('data-name') || '';
      var drel = el.getAttribute('data-rel') || '';
      var dp = callGlobal('deleteGallery', [dkind, dname, drel]);
      if (dp && typeof dp.then === 'function') {
        dp.then(function (deleted) {
          // Clear the selection entry only after the deletion actually succeeded;
          // canceling the confirm dialog must keep the card selected.
          if (deleted) delete assetSel.works[dkind + '::' + drel];
          syncAssets();
        }, syncAssets);
      } else {
        syncAssets();
      }
      return;
    }
    if (act === 'ref-add') {
      if (typeof window.pickFile === 'function') window.pickFile('assetRef');
      return;
    }
    if (act === 'delete-ref') {
      if (typeof window.appConfirm === 'function'
        && !(await window.appConfirm(trSource('确定删除该参考素材？'), { confirmText: trSource('删除'), title: trSource('请确认'), danger: true }))) return;
      callGlobal('removeWorkbenchAssetRef', [id]);
      delete assetSel.refs[id];
      syncAssets();
      syncProductionBoard();
      return;
    }
    if (act === 'apply-ref') {
      callGlobal('applyWorkbenchAssetRefToStoryboard', [id]);
      syncAssets();
      syncProductionBoard();
      return;
    }
    if (act === 'prompt-refresh') { afterAsync('loadPromptBank'); return; }
    if (act === 'use-prompt') {
      var ok = callGlobal('usePromptLibraryEntry', [el.getAttribute('data-scope') || 'saved', id]);
      if (ok) {
        showWorkbenchAssets(false);
        setActiveNav('studio');
      }
      return;
    }
    if (act === 'delete-prompt') {
      var ppScope = el.getAttribute('data-scope') || 'saved';
      var ppKey = ppScope + '::' + id;
      var pp = callGlobal('deletePromptEntry', [ppScope, id]);
      if (pp && typeof pp.then === 'function') {
        pp.then(function (deleted) {
          // Only drop the selection after a successful delete; cancel keeps the row selected.
          if (deleted) delete assetSel.prompts[ppKey];
          syncAssets();
        }, syncAssets);
      } else {
        syncAssets();
      }
      return;
    }
    if (act === 'apply-recipe') {
      callGlobal('applyRecipe', [id]);
      syncAssets();
      return;
    }
    if (act === 'open-models') {
      if (typeof window.openModal === 'function') window.openModal('modelsModal');
      return;
    }
    if (act === 'open-refmod') {
      if (typeof window.openRefmodModal === 'function') window.openRefmodModal('video');
    }
  }
  var assetSearchTimer = null;
  function onAssetInput(e) {
    var t = e.target;
    if (!t || !t.id) return;
    var id = t.id;
    if (id !== 'assetWorkSearch' && id !== 'assetRefSearch' && id !== 'assetPromptSearch') return;
    var val = String(t.value || '');
    // P-6: debounce per-keystroke re-rendering of the asset grids.
    if (assetSearchTimer) clearTimeout(assetSearchTimer);
    assetSearchTimer = setTimeout(function () {
      assetSearchTimer = null;
      if (id === 'assetWorkSearch') { assetWorkFilter.search = val; assetWorkFilter.page = 1; renderAssetWorks(); }
      else if (id === 'assetRefSearch') { assetRefFilter.search = val; renderAssetRefs(); }
      else if (id === 'assetPromptSearch') { assetPromptFilter.search = val; renderAssetPrompts(); }
    }, 180);
  }
  function onAssetChange(e) {
    var t = e.target;
    if (!t) return;
    var ckKind = t.getAttribute && t.getAttribute('data-asset-check');
    if (ckKind && assetSel[ckKind]) {
      var sKey = t.getAttribute('data-selkey') || '';
      if (sKey) {
        if (t.checked) assetSel[ckKind][sKey] = true;
        else delete assetSel[ckKind][sKey];
      }
      var card = t.closest ? t.closest('.asset-work-card, .asset-ref-card, .asset-prompt-row') : null;
      if (card) card.classList.toggle('selected', !!t.checked);
      syncAssetBulkUi(ckKind);
      return;
    }
    if (t.id === 'assetWorkSelectAll') { toggleAssetSelectAll('works', !!t.checked); return; }
    if (t.id === 'assetRefSelectAll') { toggleAssetSelectAll('refs', !!t.checked); return; }
    if (t.id === 'assetPromptSelectAll') { toggleAssetSelectAll('prompts', !!t.checked); return; }
    if (t.id === 'assetWorkKind') { assetWorkFilter.kind = String(t.value || 'all'); assetWorkFilter.page = 1; renderAssetWorks(); return; }
    if (t.id === 'assetWorkSort') { assetWorkFilter.sort = String(t.value || 'newest'); assetWorkFilter.page = 1; renderAssetWorks(); return; }
    if (t.id === 'assetWorkStarred') { assetWorkFilter.starred = !!t.checked; assetWorkFilter.page = 1; renderAssetWorks(); return; }
    if (t.id === 'assetRefType') { assetRefFilter.media_type = String(t.value || 'all'); renderAssetRefs(); return; }
    if (t.id === 'assetRefCategory') { assetRefFilter.category = String(t.value || 'all'); renderAssetRefs(); return; }
    if (t.id === 'assetPromptScope') { assetPromptFilter.scope = String(t.value || 'all'); renderAssetPrompts(); return; }
    if (t.id === 'assetPromptKind') { assetPromptFilter.kind = String(t.value || 'all'); renderAssetPrompts(); return; }
    var catId = t.getAttribute && t.getAttribute('data-asset-ref-cat');
    if (catId) { callGlobal('updateWorkbenchAssetRef', [catId, { category: t.value }]); syncAssets(); return; }
    var noteId = t.getAttribute && t.getAttribute('data-asset-ref-note');
    if (noteId) { callGlobal('updateWorkbenchAssetRef', [noteId, { note: t.value }]); syncAssets(); return; }
  }

  /* ================= custom language menu (built from #languageSelect.options) ================= */
  function syncLangTrigger() {
    var sel = byId('languageSelect');
    var cur = byId('langCur');
    if (!sel || !cur) return;
    var opt = null;
    if (sel.selectedIndex >= 0 && sel.options && sel.options[sel.selectedIndex]) opt = sel.options[sel.selectedIndex];
    if (!opt && sel.options) {
      for (var i = 0; i < sel.options.length; i++) { if (sel.options[i].value === sel.value) { opt = sel.options[i]; break; } }
    }
    cur.textContent = opt ? String(opt.textContent || opt.value) : String(sel.value || '');
  }

  function buildLangMenu() {
    var menu = byId('langMenu');
    var sel = byId('languageSelect');
    if (!menu) return;
    clearNode(menu);
    var opts = sel && sel.options ? Array.prototype.slice.call(sel.options) : [];
    var head = document.createElement('div');
    head.className = 'lang-sec';
    head.setAttribute('data-i18n-skip', '');
    var hLbl = document.createElement('span');
    hLbl.textContent = trKey('语言', '语言');
    var hCnt = document.createElement('span');
    hCnt.textContent = String(opts.length);
    head.appendChild(hLbl);
    head.appendChild(hCnt);
    menu.appendChild(head);
    opts.forEach(function (opt) {
      var btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'lang-opt';
      btn.setAttribute('role', 'option');
      btn.setAttribute('data-lang-value', String(opt.value || ''));
      btn.setAttribute('data-i18n-skip', '');
      var selected = !!(sel && String(opt.value) === String(sel.value));
      btn.setAttribute('aria-selected', selected ? 'true' : 'false');
      var nm = document.createElement('span');
      nm.className = 'nm';
      nm.textContent = String(opt.textContent || opt.value || '');
      var sub = document.createElement('span');
      sub.className = 'sub';
      sub.textContent = String(opt.value || '');
      var tick = svgIcon('M4 12l5 5L20 6', 'tick');
      btn.appendChild(nm);
      btn.appendChild(sub);
      btn.appendChild(tick);
      menu.appendChild(btn);
    });
  }

  function openLangMenu() {
    var menu = byId('langMenu');
    var btn = byId('langBtn');
    if (!menu || !btn) return;
    buildLangMenu();
    menu.hidden = false;
    btn.setAttribute('aria-expanded', 'true');
    var target = menu.querySelector('.lang-opt[aria-selected="true"]') || menu.querySelector('.lang-opt');
    if (target && typeof target.focus === 'function') { try { target.focus(); } catch (e) {} }
  }

  function closeLangMenu(restoreFocus) {
    var menu = byId('langMenu');
    var btn = byId('langBtn');
    if (!menu || !btn) return;
    if (menu.hidden) { btn.setAttribute('aria-expanded', 'false'); return; }
    menu.hidden = true;
    btn.setAttribute('aria-expanded', 'false');
    if (restoreFocus && typeof btn.focus === 'function') { try { btn.focus(); } catch (e) {} }
  }

  function toggleLangMenu() {
    var menu = byId('langMenu');
    if (!menu) return;
    if (menu.hidden) openLangMenu(); else closeLangMenu(true);
  }

  function chooseLang(value) {
    var sel = byId('languageSelect');
    closeLangMenu(false);
    if (!sel) return;
    sel.value = String(value);
    try {
      var ev;
      if (typeof window.Event === 'function') ev = new window.Event('change', { bubbles: true });
      else { ev = document.createEvent('Event'); ev.initEvent('change', true, false); }
      sel.dispatchEvent(ev);
    } catch (e) {}
    syncLangTrigger();
    var btn = byId('langBtn');
    if (btn && typeof btn.focus === 'function') { try { btn.focus(); } catch (e2) {} }
  }

  function onLangKeydown(e) {
    var menu = byId('langMenu');
    var btn = byId('langBtn');
    if (!menu || !btn || !e) return;
    var key = e.key;
    var isOpen = !menu.hidden;
    if (key === 'Escape') {
      if (isOpen) { e.preventDefault(); closeLangMenu(true); }
      return;
    }
    if (e.target === btn) {
      if ((key === 'ArrowDown' || key === 'ArrowUp') && !isOpen) {
        e.preventDefault();
        openLangMenu();
      }
      return;
    }
    if (!isOpen) return;
    var opts = Array.prototype.slice.call(menu.querySelectorAll('.lang-opt'));
    if (!opts.length) return;
    var idx = opts.indexOf(document.activeElement);
    if (key === 'ArrowDown') { e.preventDefault(); (opts[(idx + 1 + opts.length) % opts.length] || opts[0]).focus(); }
    else if (key === 'ArrowUp') { e.preventDefault(); (opts[(idx - 1 + opts.length) % opts.length] || opts[0]).focus(); }
    else if (key === 'Home') { e.preventDefault(); opts[0].focus(); }
    else if (key === 'End') { e.preventDefault(); opts[opts.length - 1].focus(); }
    else if (key === 'Tab') { closeLangMenu(false); }
  }

  /* ================= rail collapse / narrow expansion ================= */
  function isNarrow() {
    var w = Number(window.innerWidth || 0);
    return w > 0 && w <= 1100;
  }
  function isMobileDegrade() {
    var w = Number(window.innerWidth || 0);
    return w > 0 && w <= 900;
  }
  function setActiveNav(view) {
    var studio = byId('idNavStudio'), library = byId('idNavLibrary');
    if (studio) {
      if (view === 'studio') studio.setAttribute('aria-current', 'page');
      else studio.removeAttribute('aria-current');
    }
    if (library) {
      if (view === 'library') library.setAttribute('aria-current', 'page');
      else library.removeAttribute('aria-current');
    }
  }
  function setRailOpen(open) {
    var shell = byId('shell'), rail = byId('navRail'), btn = byId('btnRailCollapse');
    if (shell) shell.classList.toggle('rail-open', !!open);
    if (rail) rail.classList.toggle('rail-open', !!open);
    if (btn) {
      var label = open ? '折叠' : '展开';
      btn.setAttribute('aria-expanded', open ? 'true' : 'false');
      btn.setAttribute('title', label);
      btn.setAttribute('aria-label', label);
    }
  }
  function restoreNarrowCollapsed() {
    var rail = byId('navRail');
    if (!rail) return;
    if (rail.getAttribute('data-narrow-was-collapsed') === '1') {
      rail.removeAttribute('data-narrow-was-collapsed');
      if (typeof window.setRailCollapsed === 'function') window.setRailCollapsed(true, false);
      else rail.classList.add('collapsed');
    }
  }
  function syncRailToggle() {
    var rail = byId('navRail'), btn = byId('btnRailCollapse'), shell = byId('shell');
    if (!rail || !btn) return;
    if (isMobileDegrade()) {
      if (shell) shell.classList.remove('rail-open');
      rail.classList.remove('rail-open');
      restoreNarrowCollapsed();
      btn.setAttribute('aria-expanded', 'false');
      return;
    }
    if (isNarrow()) {
      var open = !!(shell && shell.classList.contains('rail-open'));
      var label = open ? '折叠' : '展开';
      btn.setAttribute('aria-expanded', open ? 'true' : 'false');
      btn.setAttribute('title', label);
      btn.setAttribute('aria-label', label);
      return;
    }
    if (shell) shell.classList.remove('rail-open');
    rail.classList.remove('rail-open');
    restoreNarrowCollapsed();
    var collapsed = rail.classList.contains('collapsed');
    var wideLabel = collapsed ? '展开' : '折叠';
    btn.setAttribute('aria-expanded', collapsed ? 'false' : 'true');
    btn.setAttribute('title', wideLabel);
    btn.setAttribute('aria-label', wideLabel);
  }
  function handleRailToggle() {
    if (isMobileDegrade()) return;
    if (isNarrow()) {
      var shell = byId('shell'), rail = byId('navRail');
      var open = !(shell && shell.classList.contains('rail-open'));
      if (open) {
        if (rail && rail.classList.contains('collapsed')) {
          rail.setAttribute('data-narrow-was-collapsed', '1');
          if (typeof window.setRailCollapsed === 'function') window.setRailCollapsed(false, false);
          else rail.classList.remove('collapsed');
        }
        setRailOpen(true);
      } else {
        setRailOpen(false);
        restoreNarrowCollapsed();
        syncRailToggle();
      }
      return;
    }
    if (typeof window.toggleRailCollapse === 'function') window.toggleRailCollapse();
    syncRailToggle();
  }

  /* ================= shell actions (rail / ctx / recents) ================= */
  function openLibraryAction() {
    setActiveNav('library');
    showWorkbenchAssets(true);
    var jobs = [];
    try { if (typeof window.loadGallery === 'function') jobs.push(Promise.resolve(window.loadGallery())); } catch (e) {}
    try { if (typeof window.loadPromptBank === 'function') jobs.push(Promise.resolve(window.loadPromptBank())); } catch (e2) {}
    var go = function () {
      syncGallery();
      syncAssets();
    };
    if (jobs.length) Promise.all(jobs).then(go, go);
    else go();
  }

  function promptSourceCandidates() {
    var pro = getModeKey() === 'pro';
    var task = getTaskKey();
    if (task === 'upscale') return [];
    if (pro) {
      return { swap: ['pSwapCustomPrompt', 'pSwapEditPrompt', 'pVidPrompt'], video: ['pVidPrompt'], image: ['pImgPrompt'] }[task] || ['pVidPrompt'];
    }
    return { swap: ['bSwapEditPrompt', 'bSwapCustomPrompt', 'bVidPrompt'], video: ['bVidPrompt'], image: ['bImgPrompt'] }[task] || ['bVidPrompt'];
  }
  function pickPromptSource() {
    var cands = promptSourceCandidates();
    var firstExisting = '';
    for (var i = 0; i < cands.length; i++) {
      var el = byId(cands[i]);
      if (!el) continue;
      if (!firstExisting) firstExisting = cands[i];
      if (!(el.closest && el.closest('.hidden'))) return cands[i];
    }
    return firstExisting;
  }

  function onRailClick(e) {
    var el = e.target && e.target.closest ? e.target.closest('[data-shell-action]') : null;
    if (!el) return;
    var act = el.getAttribute('data-shell-action');
    if (act === 'toggleRail') { handleRailToggle(); return; }
    if (act === 'focusStudio') {
      setActiveNav('studio');
      showWorkbenchAssets(false);
      var sc = byId('appScroll');
      if (sc) sc.scrollTop = 0;
      return;
    }
    if (act === 'openLibrary') { openLibraryAction(); return; }
  }

  function onCtxClick(e) {
    var target = e.target;
    if (!target || !target.closest) return;
    var actEl = target.closest('[data-shell-action]');
    if (actEl) {
      var act = actEl.getAttribute('data-shell-action');
      if (act === 'resetRecipe') {
        if (typeof window.resetVideoToAuto === 'function') window.resetVideoToAuto();
        syncRecipes();
        return;
      }
      if (act === 'openComfy') { if (typeof window.openModal === 'function') window.openModal('comfyModal'); return; }
      if (act === 'openRefmod') { if (typeof window.openRefmodModal === 'function') window.openRefmodModal(); return; }
      if (act === 'openPromptExpand') {
        if (getTaskKey() === 'upscale') return;
        var srcId = pickPromptSource();
        if (srcId && typeof window.openPromptExpand === 'function') window.openPromptExpand(srcId);
        return;
      }
      if (act === 'shortDramaBoard') {
        if (typeof window.prepareShortDramaBoard === 'function') window.prepareShortDramaBoard();
        syncProductionBoard();
        return;
      }
      if (act === 'addShot') {
        if (typeof window.workbenchAddShot === 'function') window.workbenchAddShot();
        syncProductionBoard();
        return;
      }
      if (act === 'storyboardRun') {
        if (typeof window.prepareShortDramaBoard === 'function') window.prepareShortDramaBoard();
        if (typeof window.submitGeneration === 'function') window.submitGeneration();
        syncProductionBoard();
        return;
      }
      if (act === 'concatShots') {
        if (typeof window.concatRenderedShots === 'function') window.concatRenderedShots();
        return;
      }
      if (act === 'addRef') {
        if (typeof window.pickFile === 'function') window.pickFile('shotsRef');
        return;
      }
      if (act === 'openQueue') {
        if (typeof window.openTaskDrawer === 'function') window.openTaskDrawer('queue');
        return;
      }
    }
    var recipeBtn = target.closest('.recipe[data-recipe-id]');
    if (recipeBtn) {
      var id = recipeBtn.getAttribute('data-recipe-id');
      if (id && typeof window.applyRecipe === 'function') window.applyRecipe(id);
      syncRecipes();
    }
  }

  function onRecentsClick(e) {
    var el = e.target && e.target.closest ? e.target.closest('.rthumb') : null;
    if (!el) return;
    var rel = el.getAttribute('data-rel') || '';
    if (rel && typeof window.selectGalleryByName === 'function') window.selectGalleryByName(rel);
  }

  hooks.onMount = function (ctx) {
    ctx = ctx || {};
    var signal = ctx.signal;
    var unsubs = [];
    var observers = [];
    var opts = signal ? { signal: signal } : undefined;
    function addCleanup(fn) {
      if (window.TelaShell && typeof window.TelaShell.onCleanup === 'function') window.TelaShell.onCleanup(fn);
    }
    function listen(el, name, fn) {
      if (!el || typeof el.addEventListener !== 'function') return;
      el.addEventListener(name, fn, opts);
      if (!signal) addCleanup(function () { try { el.removeEventListener(name, fn); } catch (e) {} });
    }
    function observe(el, options, fn) {
      if (!el || typeof window.MutationObserver !== 'function') return;
      var mo = new window.MutationObserver(fn);
      mo.observe(el, options);
      observers.push(mo);
    }

    placeStageHosts();
    syncTaskChrome();
    syncReady();
    syncPreflight();
    syncQueueBadge(null);
    syncProductionBoard();
    syncRecipes();
    syncGallery();
    syncAssets();
    syncLangTrigger();
    syncRailToggle();

    // CTA mirror: core setSwapEngine/onSwapCkptChange rewrite #bCta/#pCta without events.
    observe(byId('bCta'), { childList: true, characterData: true, subtree: true }, function () { syncCtaLabels(); });
    observe(byId('pCta'), { childList: true, characterData: true, subtree: true }, function () { syncCtaLabels(); });
    // Readiness mirror: renderModelReadiness writes #bModelReadiness/#pModelReadiness without an event.
    var onReadiness = function () { syncReady(); syncPreflight(); };
    observe(byId('bModelReadiness'), { childList: true, characterData: true, subtree: true }, onReadiness);
    observe(byId('pModelReadiness'), { childList: true, characterData: true, subtree: true }, onReadiness);
    // Language options can be (re)populated asynchronously by core/I18n (external packs).
    var onLangOptions = function () {
      syncLangTrigger();
      var menu = byId('langMenu');
      if (menu && !menu.hidden) buildLangMenu();
    };
    observe(byId('languageSelect'), { childList: true, characterData: true, subtree: true }, onLangOptions);

    // Core events (unsubscribed through TelaShell.onCleanup on unmount / rollback).
    if (window.TelaApp && typeof window.TelaApp.on === 'function') {
      var sub = function (name, fn) { var off = window.TelaApp.on(name, fn); if (typeof off === 'function') unsubs.push(off); };
      sub('task-change', function () { syncTaskChrome(); syncProductionBoard(); });
      sub('mode-change', function () { syncTaskChrome(); syncProductionBoard(); });
      sub('production-change', function () { syncProductionBoard(); });
      sub('language-change', function () {
        syncTaskChrome(); syncReady(); syncPreflight(); syncRecipes(); syncGallery(); syncAssets(); syncProductionBoard(); syncLangTrigger();
        var menu = byId('langMenu');
        if (menu && !menu.hidden) buildLangMenu();
      });
      sub('hw-update', function () { syncPreflight(); syncAssets(); });
      sub('queue-change', function (payload) { syncQueueBadge(payload); syncProductionBoard(); });
      sub('recipes-change', function () { syncRecipes(); syncAssets(); });
      sub('gallery-change', function (payload) { syncGallery(); syncAssets(); syncProductionBoard(); if (payload && payload.counts) syncLibraryCount(payload.counts); });
      sub('assets-change', function () { syncAssets(); syncProductionBoard(); });
      sub('prompts-change', function () { syncAssets(); });
      sub('modal-open', function () { closeLangMenu(false); });
    }
    addCleanup(function () {
      for (var i = 0; i < unsubs.length; i++) { try { unsubs[i](); } catch (e) {} }
      unsubs.length = 0;
      for (var j = 0; j < observers.length; j++) { try { observers[j].disconnect(); } catch (e2) {} }
      observers.length = 0;
    });

    // DOM listeners scoped to this mount via ctx.signal.
    listen(byId('navRail'), 'click', onRailClick);
    listen(byId('ctx'), 'click', onCtxClick);
    listen(byId('idRecents'), 'click', onRecentsClick);
    listen(byId('view-assets'), 'click', onAssetClick);
    listen(byId('view-assets'), 'input', onAssetInput);
    listen(byId('view-assets'), 'change', onAssetChange);
    listen(byId('assetNav'), 'click', onAssetClick);
    var langPick = byId('langPick');
    listen(byId('langBtn'), 'click', function () { toggleLangMenu(); });
    listen(langPick, 'keydown', onLangKeydown);
    listen(byId('langMenu'), 'click', function (e) {
      var el = e.target && e.target.closest ? e.target.closest('.lang-opt') : null;
      if (!el) return;
      var value = el.getAttribute('data-lang-value');
      if (value) chooseLang(value);
    });
    listen(byId('languageSelect'), 'change', function () { syncLangTrigger(); });
    listen(document, 'click', function (e) {
      var pick = byId('langPick');
      if (!pick) return;
      if (e.target && pick.contains(e.target)) return;
      closeLangMenu(false);
    });
    listen(document, 'keydown', function (e) {
      if (e && e.key === 'Escape') {
        var menu = byId('langMenu');
        if (menu && !menu.hidden) closeLangMenu(true);
      }
    });
    listen(window, 'resize', function () { syncRailToggle(); });
  };

  hooks.onUnmount = function () {
    // Listeners/observers/subscriptions are released by TelaShell.onCleanup / ctx.signal.
  };
})();
