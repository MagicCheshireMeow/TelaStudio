
/* ============================================================================
 * Tela Studio v0.4.1 Frontend State & API Orchestration (tela v0.5.1 / abi v4)
 * ========================================================================== */
const VIDEO_SIZES = {
  '0.38': { '16:9':'832x480',  '21:9':'928x416',  '9:16':'480x832',  '4:3':'704x544',  '3:4':'544x704',  '1:1':'608x608' },
  '0.4':  { '16:9':'832x480',  '21:9':'960x416',  '9:16':'480x832',  '4:3':'736x544',  '3:4':'544x736',  '1:1':'640x640' },
  '0.5':  { '16:9':'928x544',  '21:9':'1088x448', '9:16':'544x928',  '4:3':'832x608',  '3:4':'608x832',  '1:1':'704x704' },
  '0.57': { '16:9':'1024x576', '21:9':'1120x480', '9:16':'576x1024', '4:3':'864x640',  '3:4':'640x864',  '1:1':'768x768' },
  '0.7':  { '16:9':'1120x640', '21:9':'1280x544', '9:16':'640x1120', '4:3':'960x736',  '3:4':'736x960',  '1:1':'832x832' },
  '0.98': { '16:9':'1312x736', '21:9':'1504x640', '9:16':'736x1312', '4:3':'1152x864', '3:4':'864x1152', '1:1':'992x992' },
  '1.5':  { '16:9':'1632x928', '21:9':'1856x800', '9:16':'928x1632', '4:3':'1408x1056','3:4':'1056x1408','1:1':'1216x1216' },
  '2.0':  { '16:9':'1888x1056','21:9':'2144x928', '9:16':'1056x1888','4:3':'1632x1216','3:4':'1216x1632','1:1':'1408x1408' },
};
const IMAGE_SIZES = {
  '9:16|1mp':'736x1312',  '9:16|2mp':'1088x1920', '9:16|4mp':'1536x2720', '9:16|6mp':'1856x3296',
  '9:16|8mp':'2144x3808', '9:16|12mp':'2592x4608', '9:16|16mp':'3072x5440',
  '3:4|1mp':'864x1152',   '3:4|2mp':'1248x1664',  '3:4|4mp':'1728x2304',  '3:4|6mp':'2112x2816',
  '3:4|8mp':'2432x3264',  '3:4|12mp':'3008x4000', '3:4|16mp':'3456x4608',
  '4:3|1mp':'1152x864',   '4:3|2mp':'1664x1248',  '4:3|4mp':'2304x1728',  '4:3|6mp':'2816x2112',
  '4:3|8mp':'3264x2432',  '4:3|12mp':'4000x3008', '4:3|16mp':'4608x3456',
  '16:9|1mp':'1312x736',  '16:9|2mp':'1920x1088', '16:9|4mp':'2560x1440', '16:9|6mp':'3296x1856',
  '16:9|8mp':'3840x2176', '16:9|12mp':'4608x2592', '16:9|16mp':'5120x2880',
  '21:9|1mp':'1536x672',  '21:9|2mp':'2176x928',  '21:9|4mp':'3040x1312', '21:9|6mp':'3744x1600',
  '21:9|8mp':'4320x1856', '21:9|12mp':'5280x2272', '21:9|16mp':'6112x2624',
  '1:1|1mp':'1024x1024',  '1:1|2mp':'1408x1408',  '1:1|4mp':'2048x2048',  '1:1|6mp':'2464x2464',
  '1:1|8mp':'2816x2816',  '1:1|12mp':'3456x3456', '1:1|16mp':'4096x4096',
};

const PIKA_6STEP_KNOTS = '1.0,0.972973,0.923077,0.8,0.571429,0.333333,0.0';
let appStatus = null;
let lastHwData = null; // T6: latest real /api/hw payload for shell-facing queries
let recipes = [];
let promptBank = { temp: [], saved: [] };
const lastDraftSent = { video: '', swap: '', image: '' };
let galleryItems = [];
let galleryItemsAll = null; // T6: full unfiltered /api/gallery dataset for shell queries
// BASE-03：画廊分页状态（每页 8 项，自动刷新保留当前页）。
const GAL_PAGE_SIZE = 8;
let galPage = 1;
let galStarredOnly = false;
let activeStageItem = null;
let mode = 'beginner';
let task = 'video';
let activeRecipeId = '';
let expertOverride = false;
let lastPreviewPlan = null;
let previewTimer = null;
let previewSeq = 0;
let mgrPrec = 'int4';
let mgrPkgs = new Set(['swap']);
let parsedComfyCache = null;
let filePickTarget = '';
let sseSource = null;
let taskPollTimer = null;
let _taskPollWake = null;
// FFmpeg 补齐方案 B 竞态守卫：POST 在途期间抑制「!st.running 提前拆任务条」（Q7）。
let ffmpegFixPending = false;
let taskLogText = '';
const MAX_TERM_LINES = 2000;
let logAutoScroll = true;
let _logScrollRaf = 0;
let _logProgrammaticScroll = false;
let _logProgTimer = null;
let taskLogRawLines = [];

const state = {
  swap: {
    engine: 'ref2va',
    rolePath: '', roleUrl: '', roleName: '',
    vidPath: '', vidUrl: '', vidName: '', vidMeta: null,
    extraRefs: [], refmods: [], maskPath: '', maskName: '',
    pins: '', keyframeUntil: 0.9,
    target: '', roleDesc: '', charType: 'realistic', isTurnaround: false, blurMode: 'none',
    aspect: 'auto', mp: '0.98', customW: 736, customH: 1312, durMode: 'preview_5s', startSec: 0,
    lora: 'auto', loraStr: 1.0, extraLoras: [], customPrompt: '', sceneNote: '',
    sparkReblockReuse: 'on',
    upscaleMode: 'off',
    upscaler: 'off', upscalerScale: 2, upscalerQuant: 'int8',
    upscalerDetail: 1.0, upscalerInterval: 15, upscalerColorFix: 'lab', upscalerTile: 0, lastUpscaler: 'relayvsr',
    latentUpscaler: 'off', lastLatentUpscaler: '3d_conv_v1', latentUpscalerMode: 'split',
    latentUpscalerS1: 0, latentUpscalerS2: 0, latentUpscalerSplitSigma: '',
    latentUpscalerDenoise: 0.45, latentUpscalerScale: 2, latentUpscalerSize: '', latentUpscalerSparkWarmup: '',
    controlnet: 'off', controlMedia: '', controlName: '', controlStrength: 1.0, controlStart: 0.0, controlEnd: 1.0,
    dials: [],
    outName: '', outDir: '', batchCount: 1, batchSeedMode: 'random'
  },
  video: {
    submode: 'standard',
    singlePath: '', singleUrl: '', singleName: '',
    multiItems: [], // {path, url, name, media_type, sizeMode, promptOnly}
    firstPath: '', firstUrl: '', firstName: '',
    lastPath: '', lastUrl: '', lastName: '',
    audioPath: '', audioName: '',
    canvasPath: '', canvasUrl: '', canvasName: '',
    maskPath: '', maskUrl: '', maskName: '',
    maskInvert: false, maskGrow: 0, maskFeather: 8, denoise: 0.85, diffDiffusion: 'auto', facefix: false,
    refmods: [],
    shotsMode: 'frames', // frames | refmod
    shotsFollowFirst: true,
    shotsSplitExport: false,
    shots: [{ prompt: '', seconds: 5, chain: true }, { prompt: '', seconds: 5, chain: true }],
    prompt: '', aspect: '16:9', mp: '0.98', customW: 1280, customH: 736, seconds: 5, durCustomMode: false,
    audioMode: 'generate', lora: 'auto', loraStr: 1.0, extraLoras: [],
    // v0.5.0：dub/extend 子模式 + 专业参数（默认收起，后端透传）
    dubVideo: '', dubName: '',
    extendClip: '', extendName: '', extendFrames: 0, extendAt: null, extendNoAudio: false, extendSoft: false,
    extendAnchor: 'auto', extendPrefixNoise: 0,
    guidance: 'off', slg: '', refinerResidency: 'auto', metadataMode: 'embed',
    sparkReblockReuse: 'on',
    upscaleMode: 'off',
    upscaler: 'off', upscalerScale: 2, upscalerQuant: 'int8',
    upscalerDetail: 1.0, upscalerInterval: 15, upscalerColorFix: 'lab', upscalerTile: 0, lastUpscaler: 'relayvsr',
    latentUpscaler: 'off', lastLatentUpscaler: '3d_conv_v1', latentUpscalerMode: 'split',
    latentUpscalerS1: 0, latentUpscalerS2: 0, latentUpscalerSplitSigma: '',
    latentUpscalerDenoise: 0.45, latentUpscalerScale: 2, latentUpscalerSize: '', latentUpscalerSparkWarmup: '',
    controlnet: 'off', controlMedia: '', controlName: '', controlStrength: 1.0, controlStart: 0.0, controlEnd: 1.0,
    dials: [],
    proCustomized: false,
    outName: '', outDir: '', batchCount: 1, batchSeedMode: 'random'
  },
  image: {
    submode: 'standard',
    refs: [], // {path, url, name, sizeMode, promptOnly}
    canvasPath: '', canvasUrl: '', canvasName: '',
    maskPath: '', maskUrl: '', maskName: '',
    maskInvert: false, maskGrow: 0, maskFeather: 12, denoise: 0.75, diffDiffusion: 'auto', facefix: false,
    refmods: [],
    prompt: '', aspect: '9:16', mp: '4mp', customW: 1536, customH: 2720, lora: 'none', loraStr: 0.8, extraLoras: [],
    colorMatch: 'off', upscaler: 'off', upscalerScale: 2, upscalerQuant: 'int8',
    upscalerDetail: 1.0, upscalerInterval: 15, upscalerColorFix: 'lab', upscalerTile: 0, lastUpscaler: 'relayvsr',
    dials: [],
    outName: '', outDir: '', batchCount: 1, batchSeedMode: 'random'
  },
  upscale: {
    inputPath: '', inputUrl: '', inputName: '', inputMediaType: '', inputMeta: null,
    upscaler: 'relayvsr', scale: 2, quant: 'int8',
    detail: 1.0, interval: 15, colorFix: 'lab', batchSize: 0, overlap: 2, tile: 0, tileOverlap: 64, noise: 1.0,
    outName: '', outDir: '', batchCount: 1, batchSeedMode: 'random'
  }
};
let refmodDraftRefs = [];
let pendingShotRefmodAttach = null;
let pendingSingleShotIdx = -1;

let queueSnap = { paused: false, active: null, pending: [], failed: [], pending_count: 0, failed_count: 0, total_queued: 0, history_count: 0, system_busy: false, system_title: '', system_tasks: [], system_task_count: 0, pending_downloads: [], pending_download_count: 0 };
let queueSnapSig = ''; // P1-4: snapshot dedup signature to skip redundant DOM writes from SSE + polling
let historyItems = [];
let historyItemsAll = null; // T6: full unfiltered /api/history dataset for shell queries
let historySelected = new Set();
let historySearchTimer = null;
let taskDrawerTab = 'queue';
let mcpStatus = null;
let pendingQueueMode = false;
let lastSeenCompletionSeq = 0;
let _galleryReloadPromise = null;
let _submittingGen = false;
let aiVidPromptFailed = false;

function esc(s) {
  return String(s ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
}
function numOr(raw, fallback) {
  if (raw === '' || raw === null || raw === undefined) return fallback;
  const n = Number(raw);
  return Number.isNaN(n) ? fallback : n;
}
function toast(m) {
  const el = document.getElementById('toast');
  if (!el) return;
  el.textContent = m; el.classList.add('show');
  clearTimeout(window._tt);
  // T5: look up the CURRENT #toast node when the timer fires (shell swaps restore a new node;
  // a closure over the old detached node would never auto-hide the restored toast).
  window._tt = setTimeout(() => {
    const cur = document.getElementById('toast');
    if (cur) cur.classList.remove('show');
  }, 2600);
}
function secToFrames(sec) {
  const s = Math.max(0.5, Number(sec) || 5);
  return Math.max(1, Math.round((s * 24 - 5) / 17)) * 17 + 5;
}
function getVideoSize(asp, mp) {
  return (VIDEO_SIZES[mp] && VIDEO_SIZES[mp][asp]) || '1312x736';
}
function getImageSize(asp, mp) {
  if (asp === 'source' || mp === 'source' || asp === 'custom') return '';
  const a = String(asp || '9:16');
  const rawMp = String(mp || '4mp').toLowerCase();
  const m = /^\d+$/.test(rawMp) ? `${rawMp}mp` : rawMp;
  return IMAGE_SIZES[`${a}|${m}`] || '1536x2720';
}
function align32Js(v, minSide = 256, maxSide = 2560) {
  const n = Number(v);
  const clamped = Math.max(minSide, Math.min(maxSide, Number.isFinite(n) ? n : minSide));
  const maxAl = Math.max(minSide, Math.floor(maxSide / 32) * 32);
  return Math.min(maxAl, Math.max(minSide, Math.round(clamped / 32) * 32));
}
function _parseSizePairJs(rawSize, maxSide = 2560) {
  const m = String(rawSize || '').trim().match(/^(\d{2,5})\s*[x×*]\s*(\d{2,5})$/i);
  if (!m) return null;
  return [align32Js(m[1], 256, maxSide), align32Js(m[2], 256, maxSide)];
}
function getActiveCanvasSize(kind) {
  const st = state[kind] || {};
  const maxSide = kind === 'image' ? 6144 : 2560;
  if (st.aspect === 'custom') {
    const defW = kind === 'video' ? 1280 : (kind === 'image' ? 1536 : 736);
    const defH = kind === 'video' ? 736 : (kind === 'image' ? 2720 : 1312);
    return `${align32Js(st.customW ?? defW, 256, maxSide)}x${align32Js(st.customH ?? defH, 256, maxSide)}`;
  }
  if (kind === 'image') return getImageSize(st.aspect || '9:16', st.mp || '4mp') || '';
  if (kind === 'video') return getVideoSize(st.aspect || '16:9', st.mp || '0.98');
  const aspShow = st.aspect === 'auto' ? (st.vidMeta?.suggested_aspect || '9:16') : (st.aspect || '9:16');
  return getVideoSize(aspShow, st.mp || '0.98');
}
function _refreshCustomSizeUi(kind) {
  const st = state[kind] || {};
  const isCustom = st.aspect === 'custom';
  const maxSide = kind === 'image' ? 6144 : 2560;
  const wVal = align32Js(st.customW ?? (kind === 'video' ? 1280 : (kind === 'image' ? 1536 : 736)), 256, maxSide);
  const hVal = align32Js(st.customH ?? (kind === 'video' ? 736 : (kind === 'image' ? 2720 : 1312)), 256, maxSide);
  const mpTxt = ((wVal * hVal) / 1000000).toFixed(2);
  const map = {
    swap: { rows: ['bSwapCustomSizeRow', 'pSwapCustomSizeRow'], w: ['bSwapCustomW', 'pSwapCustomW'], h: ['bSwapCustomH', 'pSwapCustomH'], lbls: ['bSwapCustomSizeLbl', 'pSwapCustomSizeLbl'] },
    video: { rows: ['bVidCustomSizeRow', 'pVidCustomSizeRow'], w: ['bVidCustomW', 'pVidCustomW'], h: ['bVidCustomH', 'pVidCustomH'], lbls: ['bVidCustomSizeLbl', 'pVidCustomSizeLbl'] },
    image: { rows: ['bImgCustomSizeRow', 'pImgCustomSizeRow'], w: ['bImgCustomW', 'pImgCustomW'], h: ['bImgCustomH', 'pImgCustomH'], lbls: ['bImgCustomSizeLbl', 'pImgCustomSizeLbl'] }
  }[kind];
  if (!map) return;
  map.rows.forEach(id => document.getElementById(id)?.classList.toggle('hidden', !isCustom));
  map.w.forEach(id => { const el = document.getElementById(id); if (el && document.activeElement !== el) el.value = wVal; });
  map.h.forEach(id => { const el = document.getElementById(id); if (el && document.activeElement !== el) el.value = hVal; });
  map.lbls.forEach(id => { const el = document.getElementById(id); if (el) el.textContent = `${wVal}x${hVal} · ${mpTxt}MP`; });
}
function syncCustomSize(kind, axis, rawVal, opts = {}) {
  const st = state[kind];
  if (!st) return;
  const maxSide = kind === 'image' ? 6144 : 2560;
  const parsed = Number(rawVal);
  if (Number.isFinite(parsed) && (parsed >= 256 || opts.align)) {
    const aligned = align32Js(parsed, 256, maxSide);
    if (axis === 'w') st.customW = aligned;
    else st.customH = aligned;
  }
  const curW = st.customW ?? (kind === 'video' ? 1280 : (kind === 'image' ? 1536 : 736));
  const curH = st.customH ?? (kind === 'video' ? 736 : (kind === 'image' ? 2720 : 1312));
  if (opts.align) {
    st.customW = align32Js(curW, 256, maxSide);
    st.customH = align32Js(curH, 256, maxSide);
    const ids = kind === 'swap'
      ? (axis === 'w' ? ['bSwapCustomW', 'pSwapCustomW'] : ['bSwapCustomH', 'pSwapCustomH'])
      : (kind === 'video'
        ? (axis === 'w' ? ['bVidCustomW', 'pVidCustomW'] : ['bVidCustomH', 'pVidCustomH'])
        : (axis === 'w' ? ['bImgCustomW', 'pImgCustomW'] : ['bImgCustomH', 'pImgCustomH']));
    ids.forEach(id => { const el = document.getElementById(id); if (el) el.value = axis === 'w' ? st.customW : st.customH; });
  }
  _refreshCustomSizeUi(kind);
  if (!opts.silent) {
    if (kind === 'swap') syncSwapField('customSize', null);
    else if (kind === 'video') syncVidField('customSize', null);
    else if (kind === 'image') syncImgField('customSize', null);
  }
}
function flipCustomSize(kind) {
  const st = state[kind];
  if (!st) return;
  const maxSide = kind === 'image' ? 6144 : 2560;
  const w = align32Js(st.customW ?? (kind === 'video' ? 1280 : (kind === 'image' ? 1536 : 736)), 256, maxSide);
  const h = align32Js(st.customH ?? (kind === 'video' ? 736 : (kind === 'image' ? 2720 : 1312)), 256, maxSide);
  st.customW = h;
  st.customH = w;
  const wIds = kind === 'swap' ? ['bSwapCustomW', 'pSwapCustomW'] : (kind === 'video' ? ['bVidCustomW', 'pVidCustomW'] : ['bImgCustomW', 'pImgCustomW']);
  const hIds = kind === 'swap' ? ['bSwapCustomH', 'pSwapCustomH'] : (kind === 'video' ? ['bVidCustomH', 'pVidCustomH'] : ['bImgCustomH', 'pImgCustomH']);
  wIds.forEach(id => { const el = document.getElementById(id); if (el) el.value = st.customW; });
  hIds.forEach(id => { const el = document.getElementById(id); if (el) el.value = st.customH; });
  _refreshCustomSizeUi(kind);
  if (kind === 'swap') syncSwapField('customSize', null);
  else if (kind === 'video') syncVidField('customSize', null);
  else if (kind === 'image') syncImgField('customSize', null);
}
let _modalReturnFocus = null;
function openModal(id) {
  const modal = document.getElementById(id);
  if (!modal) return;
  // Remember the outside trigger for keyboard focus restoration on close.
  const active = document.activeElement;
  if (active && active !== document.body && !active.closest?.('.mask') && !modal.contains(active)) {
    _modalReturnFocus = active;
  }
  // 渲染失败不能阻断开窗：模型库内的任一子模块异常都只降级为控制台日志。
  if (id === 'modelsModal') {
    try { renderModelManager(); } catch (err) { console.error('renderModelManager failed:', err); }
  }
  if (id === 'settingsModal') {
    try { fillSettingsModal(); } catch (err) { console.error('fillSettingsModal failed:', err); }
    // BASE-06：开窗取设置快照，供关闭时脏检查自动保存。
    try { _captureSettingsSnapshot(); } catch {}
  }
  if (id === 'updateModal') {
    try { renderUpdateModal(); } catch (err) { console.error('renderAboutModal failed:', err); }
    // v0.5.26：异步拉取最新引擎状态，回填关于弹窗的引擎卡（不弹新窗）。
    if (!engineStatus) {
      fetchEngineStatus(false).then((st) => {
        if (st && document.getElementById('updateModal')?.classList.contains('open')) renderUpdateModal();
      }).catch(() => {});
    }
    // Fetch app self-update status asynchronously; trigger a silent check if not checked yet.
    fetchAppUpdateStatus().then((st) => {
      if (!st || !st.checked) return checkAppUpdate(false, { render: false });
      return st;
    }).then((st) => {
      if (st && document.getElementById('updateModal')?.classList.contains('open')) renderAppUpdateCard();
    }).catch(() => {});
  }
  if (id === 'engineModal') {
    try { renderEngineModal(); } catch (err) { console.error('renderEngineModal failed:', err); }
  }
  modal.classList.add('open');
  emitAppEvent('modal-open', { id });
  // R12 AC2: move focus into the opened modal (header close button is the first target).
  const focusable = modal.querySelector('button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])');
  if (focusable && typeof focusable.focus === 'function') { try { focusable.focus(); } catch {} }
  else if (typeof modal.focus === 'function') {
    modal.setAttribute('tabindex', '-1');
    try { modal.focus(); } catch {}
  }
}
function closeModal(id) {
  const modal = document.getElementById(id);
  if (!modal) return;
  modal.classList.remove('open');
  emitAppEvent('modal-close', { id });
  if (id === 'modelsModal') {
    const banner = modal.querySelector('#taskBanner');
    if (banner) {
      const anchor = document.querySelector('.topbar');
      if (anchor) anchor.after(banner);
      if (logAutoScroll) scrollTermToBottom(true);
    }
  }
  const target = _modalReturnFocus;
  _modalReturnFocus = null;
  if (target && typeof target.focus === 'function' && document.contains(target)) {
    try { target.focus(); } catch {}
  }
}

function openPromptGuideModal(topic) {
  const active = topic || (typeof task === 'string' ? task : '');
  const folds = [...document.querySelectorAll('#promptGuideBody details.pg-fold')];
  if (folds.length) {
    const readTopic = d => (typeof d.getAttribute === 'function' ? (d.getAttribute('data-pg-topic') || '') : (d.dataset?.pgTopic || ''));
    const hasTopicMeta = folds.some(d => !!readTopic(d));
    if (hasTopicMeta && active) {
      let anyMatched = false;
      folds.forEach(d => {
        const tags = readTopic(d).split(',').map(s => s.trim()).filter(Boolean);
        let shouldOpen = false;
        if (active === 'image') shouldOpen = tags.includes('image');
        else if (active === 'swap') shouldOpen = tags.includes('swap') || tags.includes('core');
        else if (active === 'video') shouldOpen = tags.includes('core') || (tags.includes('video') && tags.includes('swap'));
        if (shouldOpen) anyMatched = true;
        d.open = shouldOpen;
      });
      if (!anyMatched) folds[0].open = true;
    }
  }
  openModal('promptGuideModal');
}

function toggleAllPromptGuideSections(expand) {
  document.querySelectorAll('#promptGuideBody details.pg-fold').forEach(d => {
    d.open = !!expand;
  });
}

function syncLayoutStickyOffsets() {
  const root = document.documentElement;
  if (!root || !root.style) return;
  const tb = document.querySelector('.topbar');
  const rail = document.getElementById('proRail');
  const tbH = (tb && typeof tb.getBoundingClientRect === 'function')
    ? Math.max(0, Math.round(tb.getBoundingClientRect().height))
    : 0;
  let railH = 0;
  if (rail && mode === 'pro' && typeof rail.getBoundingClientRect === 'function') {
    const pv = document.getElementById('proView');
    if (!pv?.classList?.contains('hidden')) railH = Math.max(0, Math.round(rail.getBoundingClientRect().height));
  }
  // Only Precision has a measurable .topbar; shells without one (Instrument Desk: 40px bezel + 1px
  // edge) keep their own scoped --topbar-h token (41px) instead of an inline 54px fallback override.
  if (tbH > 0) root.style.setProperty('--topbar-h', `${tbH}px`);
  else root.style.removeProperty('--topbar-h');
  root.style.setProperty('--hwbar-h', '0px');
  root.style.setProperty('--rail-h', `${railH}px`);
}

let _layoutStickyObserver = null;
function initLayoutStickyObserver() {
  syncLayoutStickyOffsets();
  if (typeof ResizeObserver === 'function') {
    if (!_layoutStickyObserver) _layoutStickyObserver = new ResizeObserver(() => syncLayoutStickyOffsets());
    try { _layoutStickyObserver.disconnect(); } catch {}
    ['.topbar', '#proRail'].forEach(sel => {
      const el = document.querySelector(sel);
      if (el) { try { _layoutStickyObserver.observe(el); } catch {} }
    });
  }
  if (!window._layoutStickyResizeBound) {
    window._layoutStickyResizeBound = true;
    window.addEventListener('resize', syncLayoutStickyOffsets);
  }
}

const HW_DOCK_STORAGE_KEY = 'tela.ui.hwDockCollapsed';
function syncHwDockToggleState() {
  const rail = document.getElementById('navRail');
  const dock = document.getElementById('hwDock');
  const toggle = document.getElementById('hwDockToggle');
  const arrow = document.getElementById('hwDockArrow');
  const railCollapsed = !!(rail && rail.classList?.contains('collapsed'));
  const dockCollapsed = !!(dock && dock.classList?.contains('collapsed'));
  const expanded = !railCollapsed && !dockCollapsed;
  if (arrow) arrow.textContent = expanded ? '›' : '‹';
  if (toggle) {
    toggle.setAttribute?.('aria-expanded', expanded ? 'true' : 'false');
    toggle.setAttribute?.('aria-disabled', 'false');
    toggle.title = expanded ? '折叠硬件监控' : '展开硬件监控';
  }
}
function setHwDockCollapsed(collapsed, persist = false) {
  const dock = document.getElementById('hwDock');
  const c = !!collapsed;
  if (dock) dock.classList?.toggle('collapsed', c);
  syncHwDockToggleState();
  if (persist) {
    try { localStorage.setItem(HW_DOCK_STORAGE_KEY, c ? '1' : '0'); } catch {}
  }
}
function toggleHwDock() {
  const rail = document.getElementById('navRail');
  if (rail && rail.classList?.contains('collapsed')) {
    // In the 64px rail the panel is CSS-hidden: clicking the toggle expands the rail and shows it.
    setRailCollapsed(false, true);
    setHwDockCollapsed(false, true);
    return;
  }
  const dock = document.getElementById('hwDock');
  setHwDockCollapsed(!(dock && dock.classList?.contains('collapsed')), true);
}
function initHwDock() {
  let saved = null;
  try { saved = localStorage.getItem(HW_DOCK_STORAGE_KEY); } catch {}
  if (saved === '1' || saved === '0') {
    setHwDockCollapsed(saved === '1', false);
  } else {
    const narrow = typeof window !== 'undefined' && Number(window.innerWidth || 0) > 0 && window.innerWidth < 1200;
    setHwDockCollapsed(narrow, false);
  }
}

/* ===== Left nav rail collapse state (persisted) ===== */
const RAIL_STORAGE_KEY = 'tela.ui.railCollapsed';
const RAIL_WIDTHS = {
  precision: { expanded: 232, collapsed: 64 },
  'instrument-desk': { expanded: 212, collapsed: 64 },
};
function syncRailWidthForSkin() {
  const rail = document.getElementById('navRail');
  if (!rail) return;
  const widths = RAIL_WIDTHS[getUiSkin()] || RAIL_WIDTHS.precision;
  const collapsed = rail.classList.contains('collapsed');
  document.documentElement.style.setProperty('--navrail-w', collapsed ? `${widths.collapsed}px` : `${widths.expanded}px`);
}
function setRailCollapsed(collapsed, persist = false) {
  const rail = document.getElementById('navRail');
  if (!rail) return;
  const c = !!collapsed;
  rail.classList.toggle('collapsed', c);
  syncRailWidthForSkin();
  syncHwDockToggleState();
  const btn = document.getElementById('btnRailCollapse');
  if (btn) {
    const key = c ? '展开' : '折叠';
    const label = i18nValue(key, key);
    btn.setAttribute('data-title-key', key);
    btn.setAttribute('title', label);
    btn.setAttribute('aria-label', label);
    btn.setAttribute('aria-expanded', c ? 'false' : 'true');
  }
  if (persist) {
    try { localStorage.setItem(RAIL_STORAGE_KEY, c ? '1' : '0'); } catch {}
  }
}
function toggleRailCollapse() {
  const rail = document.getElementById('navRail');
  setRailCollapsed(!(rail && rail.classList.contains('collapsed')), true);
}
function initRailCollapse() {
  const rail = document.getElementById('navRail');
  if (!rail) return;
  let saved = null;
  try { saved = localStorage.getItem(RAIL_STORAGE_KEY); } catch {}
  if (saved === '1' || saved === '0') {
    setRailCollapsed(saved === '1', false);
  } else {
    const narrow = typeof window !== 'undefined' && Number(window.innerWidth || 0) > 0 && window.innerWidth <= 900;
    setRailCollapsed(narrow, false);
  }
}

let _hwTimer = null;
async function refreshHw() {
  if (typeof document !== 'undefined' && document.hidden) return;
  try {
    const d = await apiJson('/api/hw');
    lastHwData = d || null;
    if (!d || d.ok === false) {
      emitAppEvent('hw-update', getHardwareSummary());
      return;
    }
    const g = d.gpu || {};
    const gpuEl = document.getElementById('hwGpu');
    const vramEl = document.getElementById('hwVram');
    const cpuEl = document.getElementById('hwCpu');
    const ramEl = document.getElementById('hwRam');
    const runEl = document.getElementById('hwRun');
    const miniEl = document.getElementById('hwDockMini');
    const dotEl = document.getElementById('hwDockDot');
    const setBar = (barId, val) => {
      const pct = Math.max(0, Math.min(100, Number.isFinite(Number(val)) ? Number(val) : 0));
      const bar = document.getElementById(barId);
      if (bar) {
        if (bar.style) bar.style.width = `${pct.toFixed(1)}%`;
        if (bar.dataset) bar.dataset.lvl = pct >= 90 ? 'hot' : (pct >= 75 ? 'warn' : 'ok');
      }
      return pct;
    };
    const gpuPct = setBar('hwGpuBar', g.ok ? Number(g.util || 0) : 0);
    if (gpuEl) {
      if (g.ok) {
        const parts = [`${Math.round(Number(g.util || 0))}%`];
        if (g.temp != null) parts.push(`${Math.round(Number(g.temp))}°C`);
        if (g.power != null) parts.push(`${Math.round(Number(g.power))}W`);
        gpuEl.textContent = parts.join(' · ');
        gpuEl.title = g.device || '';
      } else {
        gpuEl.textContent = 'N/A';
      }
    }
    if (miniEl) miniEl.textContent = g.ok ? `${Math.round(gpuPct)}%` : '--';
    const vramPctRaw = (g.ok && Number(g.mem_total_gb || 0) > 0)
      ? (Number(g.mem_used_gb || 0) * 100 / Number(g.mem_total_gb))
      : 0;
    const vramPct = setBar('hwVramBar', vramPctRaw);
    if (vramEl) {
      vramEl.textContent = g.ok && g.mem_total_gb
        ? `${Number(g.mem_used_gb || 0).toFixed(1)}/${Number(g.mem_total_gb).toFixed(1)}G`
        : '--';
    }
    const cpuVal = (d.cpu && d.cpu.pct != null) ? Number(d.cpu.pct) : 0;
    setBar('hwCpuBar', cpuVal);
    if (cpuEl) {
      cpuEl.textContent = (d.cpu && d.cpu.pct != null) ? `${Math.round(cpuVal)}%` : '--';
    }
    const r = d.ram || {};
    const ramVal = (r.pct != null)
      ? Number(r.pct)
      : (Number(r.total_gb || 0) > 0 ? Number(r.used_gb || 0) * 100 / Number(r.total_gb) : 0);
    setBar('hwRamBar', ramVal);
    if (ramEl) {
      ramEl.textContent = r.total_gb ? `${Number(r.used_gb || 0).toFixed(1)}/${Number(r.total_gb).toFixed(1)}G` : '--';
    }
    if (dotEl) {
      dotEl.classList?.toggle('warn', vramPct >= 85 || gpuPct >= 90);
    }
    if (runEl) {
      const rInfo = d.run || {};
      const txt = String(rInfo.text || '');
      const translate = (s) => (typeof I18n !== 'undefined' && typeof I18n.text === 'function') ? I18n.text(s) : s;
      runEl.textContent = txt ? translate(txt) : '';
      runEl.title = rInfo.detail ? translate(String(rInfo.detail)) : (txt ? translate(txt) : '');
      runEl.classList?.toggle('empty', !txt);
    }
    emitAppEvent('hw-update', getHardwareSummary());
  } catch {
    // T6: IPC/fetch failure must not keep stale readings or fall back to old appStatus.hw.
    lastHwData = { ok: false, __hwError: true };
    emitAppEvent('hw-update', getHardwareSummary());
  }
  // P-6: layout sticky offsets are maintained by initLayoutStickyObserver (ResizeObserver);
  // do not force a synchronous layout read on every 3s hardware poll.
}

function startHwWatch() {
  refreshHw();
  if (_hwTimer) clearInterval(_hwTimer);
  _hwTimer = setInterval(refreshHw, 3000);
}

// Tauri 适配点 #1：fetch -> invoke('api_json')；函数签名与返回结构保持不变，业务代码零改动。
async function apiJson(url, opts = {}) {
  const invoke = window.__TAURI__?.core?.invoke || window.__TAURI__?.invoke;
  if (typeof invoke !== 'function') {
    throw new Error('Tauri IPC 未就绪：请在桌面应用中运行本界面');
  }
  let u;
  try { u = new URL(String(url), 'http://tauri.local'); }
  catch { u = new URL(String(url || '/'), 'http://tauri.local'); }
  const query = {};
  for (const [k, v] of u.searchParams.entries()) query[k] = v;
  let body = null;
  if (opts.body != null) {
    if (typeof opts.body === 'string') { try { body = JSON.parse(opts.body); } catch { body = opts.body; } }
    else body = opts.body;
  }
  // I18N-04①：合并 opts.headers（原实现忽略它），统一注入 Accept-Language: I18n.language。
  const headers = Object.assign({}, opts.headers || {});
  try {
    if (!Object.keys(headers).some(k => k.toLowerCase() === 'accept-language') && globalThis.I18n?.language) {
      headers['Accept-Language'] = I18n.language;
    }
  } catch {}
  let data;
  try {
    data = await invoke('api_json', {
      path: u.pathname,
      method: String(opts.method || 'GET').toUpperCase(),
      query,
      body,
      headers,
    });
  } catch (e) {
    // 后端 AppError 序列化为 {code,message,detail}；保持原 throw Error(detail) 语义。
    const detail = (e && (e.detail || e.message)) || `请求失败 (${u.pathname})`;
    throw new Error(detail);
  }
  return data;
}

// T6: shell-visible core events; shells subscribe via TelaApp.on(name, fn).
function emitAppEvent(name, payload) {
  try {
    if (window.TelaApp && typeof window.TelaApp.emit === 'function') window.TelaApp.emit(name, payload);
  } catch {}
}

// 版本标签统一：后端 version / update.current_version 已是 'v0.4.15 build ...'（自带 v），
// 绝不再拼 'v'+ 前缀造成 vv 双前缀；这里只保证有且仅有一个前导 v。
function verLabel(v, fallback) {
  const s = String(v || fallback || '').trim();
  if (!s) return 'v…';
  return s.charAt(0).toLowerCase() === 'v' ? s : ('v' + s);
}

/* ================= CUSTOM TITLEBAR / WINDOW CONTROLS ================= */
// withGlobalTauri:true exposes the window API; all calls stay optional so plain
// browser previews and jsdom QA harnesses degrade to no-ops.
function _tauriWindow() {
  try { return window.__TAURI__?.window?.getCurrentWindow?.() || null; } catch { return null; }
}
function i18nValue(key, fallback) {
  try {
    const value = window.I18n?.t?.(key);
    if (typeof value === 'string' && value && value !== key) return value;
  } catch { /* Non-Tauri harness without a dictionary. */ }
  return fallback == null ? key : fallback;
}
function syncI18nAttrs() {
  document.querySelectorAll('[data-title-key]').forEach(el => {
    const key = el.getAttribute('data-title-key');
    if (!key) return;
    const label = i18nValue(key, el.getAttribute('title') || el.getAttribute('aria-label') || key);
    if (el.hasAttribute('title')) el.setAttribute('title', label);
    if (el.hasAttribute('aria-label')) el.setAttribute('aria-label', label);
  });
}

/* ================= APP CONFIRM DIALOG ================= */
// Tauri withGlobalTauri overrides window.confirm with an async dialog helper
// returning a Promise. Classic `if (!confirm(...)) return` checks are therefore
// always falsy and destructive actions run before the user answers. This app-owned
// modal returns a Promise and must be awaited before any mutation starts.
let _appConfirmActive = null;
function _confirmText(value, fallback) {
  try {
    const translated = window.I18n?.text?.(value);
    if (typeof translated === 'string' && translated) return translated;
  } catch { /* Plain browser preview without dictionaries. */ }
  return fallback == null ? String(value ?? '') : fallback;
}
function _confirmKindClass(kind) {
  if (kind === 'red' || kind === 'danger') return 'btn btn-sm btn-red';
  if (kind === 'blue' || kind === 'primary') return 'btn btn-sm btn-blue';
  return 'btn btn-sm';
}
function appConfirmAction(message, options = {}) {
  return new Promise(resolve => {
    if (_appConfirmActive) { resolve(options.cancelValue ?? false); return; }
    const prevFocus = document.activeElement;
    const mask = document.createElement('div');
    mask.className = 'mask open confirm-mask';
    mask.setAttribute('data-confirm-mask', '1');
    const modal = document.createElement('div');
    modal.className = 'modal confirm-modal';
    modal.setAttribute('role', 'dialog');
    modal.setAttribute('aria-modal', 'true');
    const head = document.createElement('div');
    head.className = 'modal-h';
    const title = document.createElement('strong');
    title.textContent = options.title || _confirmText('请确认', '请确认');
    head.appendChild(title);
    const body = document.createElement('div');
    body.className = 'modal-b confirm-body';
    const msg = document.createElement('div');
    msg.className = 'confirm-msg';
    msg.textContent = String(message == null ? '' : message);
    body.appendChild(msg);
    const foot = document.createElement('div');
    foot.className = 'modal-f confirm-foot';
    const leftBox = document.createElement('div');
    leftBox.className = 'confirm-foot-left';
    const rightBox = document.createElement('div');
    rightBox.className = 'confirm-foot-right';
    foot.appendChild(leftBox);
    foot.appendChild(rightBox);
    modal.appendChild(head);
    modal.appendChild(body);
    modal.appendChild(foot);
    mask.appendChild(modal);

    const actions = Array.isArray(options.actions) && options.actions.length
      ? options.actions
      : [
        { value: false, label: options.cancelText || _confirmText('取消', '取消'), kind: 'ghost', side: 'left' },
        { value: true, label: options.confirmText || _confirmText('确定', '确定'), kind: options.danger ? 'red' : 'blue', side: 'right' },
      ];
    let focusBtn = null;
    const buttons = [];
    const finish = value => {
      if (!_appConfirmActive || _appConfirmActive.mask !== mask) return;
      _appConfirmActive = null;
      document.removeEventListener('keydown', onKey, true);
      try { mask.remove(); } catch {}
      try { prevFocus?.focus?.(); } catch {}
      resolve(value);
    };
    const onKey = event => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        finish(options.cancelValue ?? false);
      }
    };
    actions.forEach(action => {
      const def = typeof action === 'string' ? { value: action, label: action } : action;
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = _confirmKindClass(def.kind);
      btn.textContent = def.label || '';
      btn.setAttribute('data-confirm-value', String(def.value));
      btn.addEventListener('click', event => {
        event.preventDefault();
        event.stopPropagation();
        finish(def.value);
      });
      (def.side === 'left' ? leftBox : rightBox).appendChild(btn);
      buttons.push({ def, btn });
      if (def.value === options.focusValue) focusBtn = btn;
    });
    if (!focusBtn) focusBtn = buttons.find(b => b.def.focus)?.btn || buttons[0]?.btn || null;
    mask.addEventListener('mousedown', event => {
      if (event.target === mask) {
        event.preventDefault();
        finish(options.cancelValue ?? false);
      }
    });
    mask.addEventListener('click', event => {
      event.stopPropagation();
    });
    document.body.appendChild(mask);
    _appConfirmActive = { mask };
    document.addEventListener('keydown', onKey, true);
    try { focusBtn?.focus?.(); } catch {}
  });
}
function appConfirm(message, options = {}) {
  const mapped = {
    title: options.title || _confirmText('请确认', '请确认'),
    cancelText: options.cancelText || _confirmText('取消', '取消'),
    confirmText: options.confirmText || _confirmText('确定', '确定'),
    danger: !!options.danger,
    cancelValue: false,
    focusValue: options.danger ? false : true,
  };
  return appConfirmAction(message, mapped).then(value => value === true);
}
window.appConfirm = appConfirm;
window.appConfirmAction = appConfirmAction;

/* ================= CLOSE CONFIRM / TRAY ================= */
function _tauriInvoke(cmd, args) {
  try {
    const core = window.__TAURI__?.core;
    if (core && typeof core.invoke === 'function') return Promise.resolve(core.invoke(cmd, args)).catch(() => null);
  } catch { /* Browser preview. */ }
  return Promise.resolve(null);
}
let _closeConfirmPending = false;
async function showCloseConfirm() {
  if (_appConfirmActive || _closeConfirmPending) return;
  _closeConfirmPending = true;
  try {
    const msg = [
      _confirmText('关闭后将中断正在运行和排队中的任务。', '关闭后将中断正在运行和排队中的任务。'),
      '',
      _confirmText('选择「最小化到托盘」可让任务在后台继续运行。', '选择「最小化到托盘」可让任务在后台继续运行。'),
    ].join('\n');
    const choice = await appConfirmAction(msg, {
      title: _confirmText('关闭确认', '关闭确认'),
      actions: [
        { value: 'cancel', label: _confirmText('取消', '取消'), kind: 'ghost', side: 'left' },
        { value: 'tray', label: _confirmText('最小化到托盘', '最小化到托盘'), kind: 'blue', side: 'right', focus: true },
        { value: 'quit', label: _confirmText('退出并关闭', '退出并关闭'), kind: 'red', side: 'right' },
      ],
      cancelValue: 'cancel',
      focusValue: 'tray',
    });
    if (choice === 'tray') {
      const res = await _tauriInvoke('api_hide_to_tray');
      if (res == null) winMinimize();
    } else if (choice === 'quit') {
      await _tauriInvoke('api_confirm_close');
    }
  } finally {
    _closeConfirmPending = false;
  }
}
window.showCloseConfirm = showCloseConfirm;
function bindCloseRequestListener() {
  if (window._closeRequestBound) return;
  const listenFn = window.__TAURI__?.event?.listen || window.__TAURI__?.listen;
  if (typeof listenFn !== 'function') return;
  window._closeRequestBound = true;
  Promise.resolve(listenFn('tela://close-requested', () => { showCloseConfirm(); }))
    .catch(() => { window._closeRequestBound = false; });
}

let _titlebarMaximized = false;
async function syncMaximizeIcon() {
  let maximized = _titlebarMaximized;
  try {
    const w = _tauriWindow();
    if (w && typeof w.isMaximized === 'function') maximized = await w.isMaximized();
  } catch { /* Keep the last known state when the window API is unavailable. */ }
  if (typeof maximized !== 'boolean') maximized = _titlebarMaximized;
  if (maximized === _titlebarMaximized) return;
  _titlebarMaximized = maximized;
  document.getElementById('icoMax')?.classList.toggle('hidden', maximized);
  document.getElementById('icoRestore')?.classList.toggle('hidden', !maximized);
  const btn = document.getElementById('winMax');
  if (!btn) return;
  const key = maximized ? 'win.restore' : 'win.maximize';
  const label = i18nValue(key, maximized ? '恢复' : '最大化');
  btn.setAttribute('data-title-key', key);
  btn.setAttribute('title', label);
  btn.setAttribute('aria-label', label);
}
function winMinimize() { try { _tauriWindow()?.minimize?.(); } catch {} }
function winClose() { showCloseConfirm(); }
async function winToggleMaximize() {
  try { await _tauriWindow()?.toggleMaximize?.(); } catch {}
  await syncMaximizeIcon();
}
function bindTitlebarInteractions() {
  const bar = document.getElementById('titlebar');
  if (bar && !bar._titlebarBound) {
    bar._titlebarBound = true;
    // Drag regions are isolated on .tb-brand/.tb-drag; buttons never fall inside them.
    bar.addEventListener('dblclick', event => {
      if (event.target?.closest?.('button, a, input, select, textarea, .language-switch')) return;
      winToggleMaximize();
    });
  }
  try {
    const w = _tauriWindow();
    if (w && typeof w.onResized === 'function' && !window._titlebarResizedHooked) {
      window._titlebarResizedHooked = true;
      Promise.resolve(w.onResized(() => { syncMaximizeIcon(); })).catch(() => {});
    }
  } catch {}
  if (!window._titlebarWinResizeBound) {
    window._titlebarWinResizeBound = true;
    window.addEventListener('resize', () => { syncMaximizeIcon(); });
  }
}

// T5: cache the scanned language list so newly mounted shell DOM can be re-populated on switch.
let availableLanguagesCache = null;

// External links: always delegate to the OS default program via the native bridge.
// Never navigate the current WebView (window.location.href caused in-app navigation).
function openExternal(event, url) {
  if (!url) return;
  event?.preventDefault?.();
  try {
    const core = window.__TAURI__?.core;
    if (core && typeof core.invoke === 'function') {
      Promise.resolve(core.invoke('api_open_external', { url })).catch(() => {});
      return;
    }
  } catch { /* Fall through to the non-Tauri preview path. */ }
  // Browser preview only: a new tab is acceptable; replacing this page is not.
  try { window.open(url, '_blank', 'noopener,noreferrer'); } catch {}
}

/* ================= BOOT & STATUS SYNC ================= */
async function loadStatus() {
  let statusOk = false;
  try {
    appStatus = await apiJson('/api/status');
    statusOk = true;
    // Requirement A: populate the language dropdown from the backend availability scan once at startup.
    // Always seed the default three options first (also covers QA harnesses / non-Tauri previews),
    // then replace with the real scanned list when the backend responds.
    if (window.I18n && typeof I18n.setAvailableLanguages === 'function' && !window.__langListLoaded) {
      window.__langListLoaded = true;
      I18n.setAvailableLanguages(null);
      if (typeof I18n.loadAvailableLanguages === 'function') {
        I18n.loadAvailableLanguages().then(list => {
          if (list) {
            availableLanguagesCache = list;
            I18n.setAvailableLanguages(list);
          }
        }).catch(() => {});
      }
    }
    document.getElementById('verTag').textContent = verLabel(appStatus.version, '0.4.15');
    const wasBooted = !!window._booted;
    const savedUiMode = appStatus.config?.user_ui_mode;
    if (savedUiMode && !wasBooted) mode = savedUiMode === 'pro' ? 'pro' : 'beginner';
    if (!wasBooted) {
      mgrPrec = appStatus.env?.doctor?.recommended_precision || 'int4';
      window._booted = true;
    }
    // 单个可选渲染步骤失败不应毁掉整个界面：逐步骤隔离（同 openModal 的容错做法）。
    const guard = (label, fn) => {
      try { fn(); } catch (e) { console.warn('[loadStatus] ' + label + ' 失败：' + (e?.message || e)); }
    };
    guard('renderTopHardware', renderTopHardware);
    guard('populateModelSelectors', populateModelSelectors);
    guard('setSwapEngine', () => setSwapEngine(state.swap.engine || 'ref2va', { preserveMp: true, preserveCkpt: true, silent: true }));
    if (!wasBooted) {
      if (appStatus.config?.expert_override_default) {
        guard('toggleExpertOverride', () => toggleExpertOverride(true, { skipSave: true }));
      }
      guard('setMode', () => setMode(mode, false));
      guard('setTask', () => setTask(task));
    } else {
      guard('refreshCompatibilitySelects', refreshCompatibilitySelects);
      guard('updateStepSummaries', updateStepSummaries);
      guard('refreshOom', refreshOom);
    }
    if (appStatus.queue) {
      guard('applyQueueSnapshot', () => {
        applyQueueSnapshot(appStatus.queue);
        if (appStatus.queue.completion_seq != null) lastSeenCompletionSeq = Number(appStatus.queue.completion_seq) || 0;
      });
    }
    if (appStatus.mcp) {
      mcpStatus = appStatus.mcp;
      if (document.getElementById('settingsModal')?.classList.contains('open')) guard('renderMcpSettings', renderMcpSettings);
    }
    const hasRunningQueue = !!(appStatus.task?.running || appStatus.queue?.active || (!appStatus.queue?.paused && (appStatus.queue?.pending_count || 0) > 0));
    if (hasRunningQueue) {
      guard('showRunningTask', () => {
        showRunningTask(appStatus.task?.running ? appStatus.task : (appStatus.queue?.active || appStatus.task));
        if (!sseSource) startTaskWatch(true);
      });
    }
    // Startup no longer auto-opens the model manager. When models_dir is empty,
    // the non-modal readiness panels (#bModelReadiness/#pModelReadiness, "view missing"
    // button) guide the user instead of blocking the main UI with a modal.
    guard('syncUpdateMetaFromStatus', syncUpdateMetaFromStatus);
    guard('syncIntegrityStatus', () => syncIntegrityStatus(appStatus));
    guard('updateAutoShutdownUi', updateAutoShutdownUi);
  } catch (e) {
    toast('加载后端状态失败：' + e.message);
  } finally {
    // 右侧预览必须渲染：即使前面某个可选渲染步骤失败也要执行。
    // 原实现把 schedulePreview 放在 try 末尾，任一步抛错即跳过 → 右侧大片空白。
    if (statusOk) {
      try { schedulePreview(true); }
      catch (e) { console.warn('[loadStatus] schedulePreview 失败：' + (e?.message || e)); }
    }
  }
}

async function loadRecipes() {
  try {
    const data = await apiJson('/api/recipes');
    // 后端 /api/recipes 返回 {items,count}（兼容旧 recipes 字段）。
    recipes = data.items || data.recipes || [];
    renderRecipePills();
    emitAppEvent('recipes-change', getRecipeView());
    return recipes;
  } catch (err) {
    // 静默降级（QA C 组契约：loadRecipes 失败无 toast，避免首屏噪声）；仅控制台可诊断。
    try { console.warn('加载配方失败', err); } catch {}
    return recipes || [];
  }
}

/* ================= PROMPT REUSE (TEMP SESSION + SAVED LIBRARY) ================= */
// T6: real Rust /api/prompts returns {items:[{id,kind,text,title,ts,saved?}],count}; legacy/mock
// payloads may use {temp:[],saved:[]}. Normalize both shapes so real data always lands in promptBank.
function normalizePromptBankPayload(data) {
  const out = { temp: [], saved: [] };
  if (data && Array.isArray(data.items)) {
    data.items.forEach(raw => {
      if (!raw || typeof raw !== 'object') return;
      if (raw.saved === true) out.saved.push(raw);
      else out.temp.push(raw);
    });
    return out;
  }
  if (data && Array.isArray(data.temp)) out.temp = data.temp;
  if (data && Array.isArray(data.saved)) out.saved = data.saved;
  return out;
}

function applyPromptBankPayload(data) {
  promptBank = normalizePromptBankPayload(data);
  try { renderPromptHistories(); } catch {}
  emitAppEvent('prompts-change', { counts: getPromptLibraryCounts() });
  return promptBank;
}

async function refreshPromptBankFromApi() {
  const data = await apiJson('/api/prompts');
  return applyPromptBankPayload(data);
}

// POST /api/prompts/* return {ok,item} or {ok,deleted,id} in Rust; reload authoritative list unless
// the response itself carries temp/saved lists (legacy test stubs).
async function _syncPromptBankAfterMutation(data) {
  if (data && (Array.isArray(data.temp) || Array.isArray(data.saved))) return applyPromptBankPayload(data);
  try { return await refreshPromptBankFromApi(); } catch { return promptBank; }
}

async function loadPromptBank() {
  try {
    const data = await apiJson('/api/prompts');
    applyPromptBankPayload(data);
    return promptBank;
  } catch (err) {
    // 静默降级（QA C 组契约：loadPromptBank 失败无 toast，避免首屏噪声）；仅控制台可诊断。
    try { console.warn('加载提示词库失败', err); } catch {}
    return promptBank;
  }
}

function getPromptTextByKind(kind) {
  if (kind === 'video') return (state.video.prompt || '').trim();
  if (kind === 'swap') return (state.swap.customPrompt || '').trim();
  return (state.image.prompt || '').trim();
}

function applyPromptEntry(kind, text) {
  if (kind === 'video') syncVidField('prompt', text);
  else if (kind === 'swap') syncSwapField('customPrompt', text);
  else syncImgField('prompt', text);
  toast('已一键填入提示词');
}

async function captureDraftPrompt(kind, rawText) {
  const txt = String(rawText || '').trim();
  if (txt.length < 4 || lastDraftSent[kind] === txt) return;
  lastDraftSent[kind] = txt;
  try {
    const data = await apiJson('/api/prompts/temp', {
      method: 'POST',
      body: JSON.stringify({ kind, text: txt })
    });
    await _syncPromptBankAfterMutation(data);
  } catch {}
}

async function saveCurrentPrompt(kind, btn) {
  const txt = getPromptTextByKind(kind);
  if (!txt) return toast('请先输入提示词内容再保存');
  try {
    const data = await apiJson('/api/prompts/saved', {
      method: 'POST',
      body: JSON.stringify({ kind, text: txt })
    });
    await _syncPromptBankAfterMutation(data);
    const fold = btn?.closest?.('details.ph-fold');
    if (fold) fold.open = true;
    toast('已永久保存提示词（重启后仍保留）');
  } catch (err) { toast(err.message); }
}

async function savePromptFromTemp(id) {
  const item = (promptBank.temp || []).find(x => x.id === id);
  if (!item) return;
  try {
    const data = await apiJson('/api/prompts/saved', {
      method: 'POST',
      body: JSON.stringify({ kind: item.kind, text: item.text })
    });
    await _syncPromptBankAfterMutation(data);
    toast('已永久保存提示词（重启后仍保留）');
  } catch (err) { toast(err.message); }
}

// T6 shell-facing prompt library actions (real /api/prompts/saved + authoritative reload).
async function savePromptToLibrary(kind, text, title = '') {
  const k = String(kind || task || 'video');
  const txt = String(text || '').trim();
  if (!txt) { toast('请先输入提示词内容再保存'); return null; }
  const payload = { kind: k, text: txt };
  const ttl = String(title || '').trim();
  if (ttl) payload.title = ttl;
  const data = await apiJson('/api/prompts/saved', { method: 'POST', body: JSON.stringify(payload) });
  const bank = await _syncPromptBankAfterMutation(data);
  toast('已永久保存提示词（重启后仍保留）');
  return { ok: true, item: data && data.item ? data.item : null, bank };
}

async function promotePromptFromTemp(id) {
  const item = (promptBank.temp || []).find(x => x.id === id);
  if (!item) return null;
  const payload = { kind: item.kind || 'video', text: item.text || '' };
  if (item.title) payload.title = item.title;
  const data = await apiJson('/api/prompts/saved', { method: 'POST', body: JSON.stringify(payload) });
  const bank = await _syncPromptBankAfterMutation(data);
  toast('已永久保存提示词（重启后仍保留）');
  return { ok: true, item: data && data.item ? data.item : item, bank };
}

async function deletePromptEntry(scope, id) {
  if (!(await appConfirm(I18n.text('确定删除该提示词？'), { confirmText: I18n.text('删除'), danger: true }))) return false;
  try {
    const url = scope === 'saved'
      ? '/api/prompts/saved/' + encodeURIComponent(id)
      : '/api/prompts/temp/' + encodeURIComponent(id);
    const data = await apiJson(url, { method: 'DELETE' });
    await _syncPromptBankAfterMutation(data);
    toast(scope === 'saved' ? '已删除已保存提示词' : '已移除临时记录');
    return true;
  } catch (err) { toast(err.message); return false; }
}

// 资产中心：批量删除选中提示词（[{scope:'saved'|'temp', id}]，后端逐项删除）。
async function deletePromptEntries(entries, opts = {}) {
  const items = (Array.isArray(entries) ? entries : [])
    .map(x => ({ scope: String((x && x.scope) === 'temp' ? 'temp' : 'saved'), id: String((x && x.id) || '') }))
    .filter(x => x.id);
  if (!items.length) return { ok: false, empty: true, deleted: 0, failed: [] };
  if (!(opts && opts.skipConfirm)) {
    const msg = I18n.text('确定删除选中的 ' + items.length + ' 条提示词？已保存项将从磁盘移除，无法恢复。');
    if (!(await appConfirm(msg, { confirmText: I18n.text('批量删除'), title: I18n.text('请确认'), danger: true }))) {
      return { ok: false, canceled: true, deleted: 0, failed: [] };
    }
  }
  try {
    const res = await apiJson('/api/prompts/delete-batch', { method: 'POST', body: JSON.stringify({ items }) });
    await _syncPromptBankAfterMutation(res);
    const deletedN = Number(res && res.deleted) || 0;
    const failed = Array.isArray(res && res.failed) ? res.failed : [];
    if (deletedN > 0) toast('已删除 ' + deletedN + ' 条提示词' + (failed.length ? '，' + failed.length + ' 条失败' : ''));
    else if (failed.length) toast(I18n.text('批量删除失败：') + String((failed[0] && failed[0].error) || ''));
    return { ok: true, deleted: deletedN, failed };
  } catch (err) {
    toast(err.message);
    return { ok: false, deleted: 0, failed: [], error: err.message };
  }
}

// 资产中心：一键清空提示词库（scope=all|saved|temp；后端清空 prompts.json / 内存临时区）。
async function clearPromptLibrary(scope = 'all', opts = {}) {
  const counts = getPromptLibraryCounts();
  const sc = ['saved', 'temp'].includes(String(scope || '')) ? String(scope) : 'all';
  const total = sc === 'saved' ? counts.saved : (sc === 'temp' ? counts.temp : counts.all);
  if (!total) return { ok: false, empty: true, saved: 0, temp: 0 };
  if (!(opts && opts.skipConfirm)) {
    const label = sc === 'saved' ? '全部已保存提示词' : (sc === 'temp' ? '全部临时提示词' : '全部提示词（已保存与临时）');
    const msg = I18n.text('确定一键清空' + label + '？共 ' + total + ' 条，无法恢复。');
    if (!(await appConfirm(msg, { confirmText: I18n.text('一键清空'), title: I18n.text('请确认'), danger: true }))) {
      return { ok: false, canceled: true, saved: 0, temp: 0 };
    }
  }
  try {
    const res = await apiJson('/api/prompts/clear', { method: 'POST', body: JSON.stringify({ scope: sc }) });
    await _syncPromptBankAfterMutation(res);
    const savedN = Number(res && res.saved) || 0;
    const tempN = Number(res && res.temp) || 0;
    toast('已清空 ' + (savedN + tempN) + ' 条提示词');
    return { ok: true, saved: savedN, temp: tempN };
  } catch (err) {
    toast(err.message);
    return { ok: false, saved: 0, temp: 0, error: err.message };
  }
}

function fillPromptById(scope, id) {
  const list = scope === 'saved' ? (promptBank.saved || []) : (promptBank.temp || []);
  const item = list.find(x => x.id === id);
  if (item) { applyPromptEntry(item.kind, item.text); return true; }
  return false;
}

function renderPromptHistories() {
  document.querySelectorAll('details.ph-fold[data-prompt-kind]').forEach(fold => {
    const kind = fold.dataset.promptKind || 'video';
    const savedList = (promptBank.saved || []).filter(x => x.kind === kind);
    const savedSet = new Set(savedList.map(x => x.text));
    const tempList = (promptBank.temp || []).filter(x => x.kind === kind);
    const total = savedList.length + tempList.length;
    const cntEl = fold.querySelector('.ph-cnt');
    if (cntEl) {
      cntEl.textContent = total ? `（已保存 ${savedList.length} · 临时 ${tempList.length}）` : '（暂无记录）';
    }
    const body = fold.querySelector('.ph-body');
    if (!body) return;
    if (!total) {
      body.innerHTML = '<div class="ph-note">暂无提示词记录：写完或生成后会自动暂存（下次启动自动清空），点「+ 保存当前」可永久保留。</div>';
      return;
    }
    const rows = [
      '<div class="ph-note">未单独保存的临时记录在下次启动时自动清空；点击内容或「填入」可一键填充。</div>'
    ];
    savedList.forEach(item => {
      rows.push(`<div class="ph-row">
        <span class="ph-tag saved">已保存</span>
        <span class="ph-txt" data-i18n-skip title="${esc(item.text)}" data-scope="saved" data-id="${esc(item.id)}" onclick="fillPromptById(this.dataset.scope, this.dataset.id)">${esc(item.title || item.text)}</span>
        <div class="ph-ops">
          <button type="button" class="btn btn-sm btn-blue" data-scope="saved" data-id="${esc(item.id)}" onclick="fillPromptById(this.dataset.scope, this.dataset.id)">填入</button>
          <button type="button" class="btn btn-sm" title="删除" data-scope="saved" data-id="${esc(item.id)}" onclick="deletePromptEntry(this.dataset.scope, this.dataset.id)">×</button>
        </div>
      </div>`);
    });
    tempList.forEach(item => {
      const alreadySaved = savedSet.has(item.text);
      rows.push(`<div class="ph-row">
        <span class="ph-tag temp">临时</span>
        <span class="ph-txt" data-i18n-skip title="${esc(item.text)}" data-scope="temp" data-id="${esc(item.id)}" onclick="fillPromptById(this.dataset.scope, this.dataset.id)">${esc(item.title || item.text)}</span>
        <div class="ph-ops">
          <button type="button" class="btn btn-sm btn-blue" data-scope="temp" data-id="${esc(item.id)}" onclick="fillPromptById(this.dataset.scope, this.dataset.id)">填入</button>
          ${alreadySaved ? '' : `<button type="button" class="btn btn-sm" data-id="${esc(item.id)}" onclick="savePromptFromTemp(this.dataset.id)">保存</button>`}
          <button type="button" class="btn btn-sm" title="移除临时记录" data-scope="temp" data-id="${esc(item.id)}" onclick="deletePromptEntry(this.dataset.scope, this.dataset.id)">×</button>
        </div>
      </div>`);
    });
    body.innerHTML = rows.join('');
  });
}

async function loadGallery() {
  try {
    // T6: always fetch the full gallery dataset; renderGallery applies the legacy starred/task
    // filters client-side, so shell queries (getGalleryView/getGalleryCounts) always see all items.
    const data = await apiJson('/api/gallery');
    galleryItemsAll = Array.isArray(data.items) ? data.items : [];
    galleryItems = galleryItemsAll;
    renderGallery();
    emitAppEvent('gallery-change', { counts: getGalleryCounts() });
    // R7-05 / P-7-2: keep polling with backoff while thumbs are pending (overall 5 min cap);
    // Backend broadcasts gallery_thumbs_updated once drained; one refresh suffices, no 8-retry cutoff.
    if (data?.thumbs_pending) {
      if (!_galleryThumbPending) {
        _galleryThumbPending = true;
        _galleryThumbPendingSince = Date.now();
      }
      _scheduleGalleryThumbRetry();
    } else {
      _galleryThumbPending = false;
      _galleryThumbPendingSince = 0;
      if (_galleryThumbRetryTimer) {
        clearTimeout(_galleryThumbRetryTimer);
        _galleryThumbRetryTimer = null;
      }
    }
  } catch {}
}

async function toggleGalStarFilter() {
  galStarredOnly = !galStarredOnly;
  const btn = document.getElementById('galStarFilterBtn');
  if (btn) btn.classList.toggle('btn-blue', galStarredOnly);
  await loadGallery();
}

async function toggleGalleryStar(kind, rel, ev) {
  if (ev) ev.stopPropagation();
  const item = (galleryItems || []).find(x => x.kind === kind && (x.rel || x.name) === rel);
  const next = item ? !item.starred : true;
  try {
    const res = await apiJson('/api/gallery/star', {
      method: 'POST',
      body: JSON.stringify({ kind, rel, starred: next })
    });
    if (item) item.starred = !!res.starred;
    if (activeStageItem && activeStageItem.kind === kind && (activeStageItem.rel || activeStageItem.name) === rel) {
      activeStageItem.starred = !!res.starred;
    }
    if (galStarredOnly && !res.starred) await loadGallery();
    else { renderGallery(); emitAppEvent('gallery-change', { counts: getGalleryCounts() }); }
    toast(res.starred ? '已收藏该作品' : '已取消收藏');
  } catch (err) { toast(err.message); }
}

// R4-02: task result rel carries bucket prefix (videos/x.mp4), gallery item.rel is bucket-relative (x.mp4 / sub/x.mp4).
// Normalize and match by kind exactly, avoiding cross-kind collisions on identical names.
function _bucketRel(kind, relOrName) {
  const map = { swap: 'swaps/', video: 'videos/', image: 'images' + '/', upscale: 'upscales/' };
  let rel = String(relOrName || '').replace(/\\/g, '/').replace(/^\/+/, '');
  const prefix = map[kind] || '';
  if (prefix && rel.toLowerCase().startsWith(prefix)) rel = rel.slice(prefix.length);
  return rel;
}

function _matchGalleryResult(kind, relOrName, name, path) {
  const rel = _bucketRel(kind, relOrName);
  const nm = String(name || '').replace(/^.*[\\/]/, '');
  const pathKey = String(path || '').replace(/\\/g, '/').toLowerCase();
  if (!rel && !nm && !pathKey) return null;
  const items = galleryItems || [];
  // R6-01: exact path match must win across the whole list before falling back to duplicate file names.
  if (pathKey) {
    const byPath = items.find(x => x.kind === kind && x.path &&
      String(x.path).replace(/\\/g, '/').toLowerCase() === pathKey);
    if (byPath) return byPath;
  }
  return items.find(x => x.kind === kind &&
    ((rel && (x.rel === rel || x.name === rel)) ||
      (nm && (x.rel === nm || x.name === nm)))) || null;
}

let _galleryThumbRetryTimer = null;
let _galleryThumbPending = false;
let _galleryThumbPendingSince = 0;
const GALLERY_THUMB_POLL_MAX_MS = 5 * 60 * 1000;

function _scheduleGalleryThumbRetry() {
  if (_galleryThumbRetryTimer) return;
  if (!_galleryThumbPendingSince) _galleryThumbPendingSince = Date.now();
  const elapsed = Date.now() - _galleryThumbPendingSince;
  if (elapsed >= GALLERY_THUMB_POLL_MAX_MS) return;
  const delay = elapsed < 15000 ? 1200 : (elapsed < 60000 ? 2500 : 4000);
  _galleryThumbRetryTimer = setTimeout(() => {
    _galleryThumbRetryTimer = null;
    loadGallery();
  }, delay);
}

async function refreshGallerySafe() {
  if (_galleryReloadPromise) return _galleryReloadPromise;
  _galleryReloadPromise = loadGallery().finally(() => { _galleryReloadPromise = null; });
  return _galleryReloadPromise;
}

async function syncGalleryForCompletedTask(snap) {
  const rawSeq = snap?.completion_seq;
  if (rawSeq === undefined || rawSeq === null) return;
  const seq = Number(rawSeq) || 0;
  if (seq <= lastSeenCompletionSeq) return;
  lastSeenCompletionSeq = seq;

  const comp = snap?.last_completed || null;
  if (comp && comp.status === 'failed') {
    toast(I18n.text('❌ ' + (comp.error || '队列中有一项任务失败，请查看日志')));
  }
  await refreshGallerySafe();
  if (document.getElementById('taskDrawerModal')?.classList.contains('open')) {
    loadHistoryList();
  }
  if (comp && comp.status === 'done' && ['swap', 'video', 'image', 'upscale'].includes(comp.kind)) {
    const resObj = comp.result || {
      kind: comp.kind,
      name: comp.output_name,
      rel: _bucketRel(comp.kind, comp.output_rel || comp.output_name),
      url: comp.result_url,
      orig_url: comp.orig_url || '',
    };
    const resKind = resObj.kind || comp.kind;
    const resName = resObj.name || comp.output_name || '';
    const resPath = resObj.path || comp.output_path || '';
    const found = _matchGalleryResult(resKind, resObj.rel || comp.output_rel || resName, resName, resPath)
      || ((resName || resObj.rel || resPath)
        ? Object.assign({ meta: {} }, resObj, { kind: resKind })
        : null);
    if (comp.kind === task && found) {
      activeStageItem = found;
      renderActiveStage();
      renderGallery();
    }
  }
}

// The top gpu-chip capsule was removed; updates degrade to no-op when those nodes are absent.
function setTopGpuSignal(tone, text) {
  const dot = document.getElementById('topDot');
  const txt = document.getElementById('topGpuTxt');
  if (dot) dot.className = tone ? `dot ${tone}` : 'dot';
  if (txt) txt.textContent = text;
}
function renderTopHardware() {
  const doc = appStatus?.env?.doctor || {};
  const env = appStatus?.env || {};
  const models = appStatus?.models || {};
  const bT = document.getElementById('bMatchTitle');
  const bS = document.getElementById('bMatchSub');
  if (!bT || !bS) return;

  const vram = doc.vram_total_gb || 0;
  const gpu = doc.gpu_name || '未检测到 GPU';
  const cc = doc.gpu_cc || 0;
  const gpus = env.gpus || [];
  const activeDev = Number(env.active_gpu_device ?? doc.gpu_device ?? 0);
  const cudaVis = env.cuda_visible_devices || '';
  const gpuPrefix = gpus.length > 1 ? `GPU #${activeDev} · ` : '';
  const cudaTag = cudaVis ? ` · CVD=${cudaVis}` : '';
  const commitAvail = env.commit_avail_gb || 0;
  const telaVer = doc.tela_version ? ` · tela ${doc.tela_version}` : '';

  if (!doc.cc_supported) {
    setTopGpuSignal('err', `${gpuPrefix}${gpu} (sm_${cc})${cudaTag} · 架构不支持`);
    bT.textContent = `${gpuPrefix}显卡架构暂不支持 (sm_${cc})`;
    bS.textContent = '官方 Tela 预编译包需 RTX 30/40/50 系 (sm_86+)，Turing sm_75 需自编译 v0.5.20+';
    return;
  }
  const isTuring = cc >= 75 && cc < 86;
  const envOk = env.cublas_ok && env.ffmpeg_ok && env.driver?.driver_ok !== false;
  const anyReady = models.ready_for_swap || models.ready_for_video || models.ready_for_image || models.ready_for_upscale;

  if (!envOk) {
    setTopGpuSignal('warn', `${gpuPrefix}${gpu} (${vram}G)${telaVer}${cudaTag} · 需补齐运行库`);
  } else if (isTuring) {
    setTopGpuSignal('warn', `${gpuPrefix}${gpu} (sm_${cc} Turing · ${vram}G)${telaVer}${cudaTag} · 需自编译内核`);
  } else if (!anyReady) {
    setTopGpuSignal('warn', `${gpuPrefix}${gpu} (${vram}G)${telaVer}${cudaTag} · 待配置模型`);
  } else {
    setTopGpuSignal('', `${gpuPrefix}${gpu} (${vram}G)${telaVer}${cudaTag} · 提交 ${commitAvail}G`);
  }

  const installed = (models.catalog || []).filter(item => item.installed).length;
  bT.textContent = `已安装 ${installed} 项模型 · ${gpuPrefix}${gpu} (${vram}G)`;
  bS.textContent = isTuring
    ? 'Turing (sm_75) 兼容 v0.5.20+，请确保使用包含 sm_75 算子的自编译 tela.exe（官方发布包仅含 sm_86/89/120）'
    : (installed
        ? `已发现 ${models.available_dit?.length || 0} 个主模型 · 当前模式能否运行见「开始」按钮上方`
        : '点击右侧「选 / 下模型」关联 ComfyUI 目录或一键下载组合');
}

function inferLoraFamilyJs(name) {
  const low = String(name || '').trim().toLowerCase();
  if (!low || low === 'none' || low === 'auto') return low || 'none';
  if (low.includes('codecopsd')) return 'codecopsd';
  if (low.includes('dwd') || low.includes('pi_h3')) return 'dwd';
  if (low.includes('anyflow')) return 'anyflow2';
  if (low.includes('pika')) return low.includes('8step') ? 'pika_8step' : 'pika';
  if (low.includes('lightx2v') || low.includes('fl2v_turbo') || low.includes('fl2v-turbo') || low.includes('ref2v_turbo') || low.includes('ref2v-turbo') || low.includes('ref2va_turbo') || (low.includes('turbo') && (low.includes('8step') || low.includes('4step') || low.includes('fusion')))) return 'lightx2v';
  return 'style';
}

function isBakedTurboCkptJs(name) {
  const low = String(name || '').trim().toLowerCase();
  if (!low || low === 'auto') return false;
  return /(fasth3|omniref|turbo|distill|6step|6-step|4step|4-step|8step|8-step)/.test(low);
}

function inferCkptPrecisionJs(name) {
  const low = String(name || '').toLowerCase();
  if (low.includes('nvfp4')) return 'nvfp4';
  if (low.includes('int4') || low.includes('w4a4') || low.includes('w4a8')) return 'int4';
  if (low.includes('bf16')) return 'bf16';
  return 'int8';
}

function inferVideoTargetRoleJs() {
  const ckpt = document.getElementById('pvCkpt')?.value || 'auto';
  if (ckpt && ckpt !== 'auto') {
    const low = ckpt.toLowerCase();
    if (low.includes('ref2v') || low.includes('singularity') || low.includes('omniref') || low.includes('fasth3')) return 'ref2va';
    return 'fl2va';
  }
  const sub = state.video.submode || 'standard';
  if (sub === 'multiref') return state.video.multiItems.length > 0 || state.video.refmods.length > 0 ? 'ref2va' : 'fl2va';
  if (sub === 'inpaint') return 'ref2va';
  if (sub === 'shots') {
    if (state.video.shotsMode === 'refmod') return 'ref2va';
    const hasFrames = !!(state.video.firstPath || state.video.lastPath || (state.video.shots || []).some(s => s && (s.first_frame || s.last_frame)));
    return hasFrames ? 'fl2va' : 'fl2va';
  }
  const hasStdRef = !!(state.video.singlePath || state.video.refmods.length);
  return (sub === 'fl2va' || !hasStdRef) ? 'fl2va' : 'ref2va';
}

function buildGroupedLoraHtml(loras, wantRole, allowAuto, isNativeImage = false) {
  const clean = (loras || []).filter(l => l.role !== 'codecopsd' && l.role !== 'dwd_adapter' && !String(l.filename || '').toLowerCase().includes('codecopsd') && !String(l.filename || '').toLowerCase().includes('dwd'));
  let html = (allowAuto ? `<option value="auto">自动匹配推荐 LoRA</option>` : '') +
             `<option value="none">不使用 LoRA（原生去噪）</option>`;
  const good = [], bad = [];
  for (const l of clean) {
    const fam = inferLoraFamilyJs(l.filename);
    if (isNativeImage) {
      if (fam === 'style') good.push(l);
      else bad.push(l);
    } else if (!wantRole || l.role === wantRole || l.role === 'any' || fam === 'style') {
      good.push(l);
    } else {
      bad.push(l);
    }
  }
  if (good.length) {
    html += `<optgroup label="✓ 匹配当前底座">` +
      good.map(l => `<option value="${esc(l.filename)}" data-i18n-skip>${esc(l.filename)} (${l.size_gb}G)</option>`).join('') +
      `</optgroup>`;
  }
  if (bad.length) {
    const grpLbl = isNativeImage ? '⚠ 视频加速 LoRA（原生生图不适用）' : `⚠ 跨线 LoRA（非 ${String(wantRole).toUpperCase()}）`;
    html += `<optgroup label="${esc(grpLbl)}">` +
      bad.map(l => `<option value="${esc(l.filename)}"${expertOverride ? '' : ' disabled'} data-i18n-skip>${esc(l.filename)} (${l.size_gb}G)</option>`).join('') +
      `</optgroup>`;
  }
  return html;
}

function populateModelSelectors() {
  const m = appStatus?.models || {};
  // 后端不同版本曾返回 string[]（旧 Rust 只填 name）、object[] 缺 precision/size_gb，
  // 甚至 null 条目。统一归一化，确保单个可选字段缺失不会中断整条状态加载链。
  const normModel = (x) => {
    if (typeof x === 'string') return { filename: x, label: x, precision: '', size_gb: '', role: '', variant: '' };
    const o = (x && typeof x === 'object') ? x : {};
    const filename = String(o.filename ?? o.name ?? '');
    return {
      ...o,
      filename,
      label: String(o.label ?? o.name ?? filename),
      precision: String(o.precision ?? '').trim(),
      size_gb: o.size_gb ?? '',
      role: String(o.role ?? ''),
      variant: String(o.variant ?? ''),
    };
  };
  const dits = (m.available_dit || []).map(normModel);
  const videoDits = dits.filter(d => d.role !== 'image' && d.role !== 'remake_swap' && d.role !== 'remake_edit');
  const swapDits = dits.filter(d => d.role !== 'image');
  const imgDits = dits.filter(d => d.role !== 'remake_swap' && d.role !== 'remake_edit');
  const loras = (m.available_loras || []).map(normModel);
  const tes = (m.available_text_encoders || []).map(normModel);
  const vaes = (m.available_image_vaes || []).map(normModel);
  const dwds = (m.available_dwd_adapters || []).map(normModel);

  const optDit = (list, autoLabel) =>
    `<option value="auto">${esc(autoLabel)}</option>` +
    list.map(d => `<option value="${esc(d.filename)}" data-i18n-skip>${esc(d.filename)} (${String(d.precision || '?').toUpperCase()} · ${esc(String(d.size_gb ?? '?'))}G)</option>`).join('');

  const fillKeep = (id, html, fallback) => {
    const el = document.getElementById(id);
    if (!el) return;
    const prev = el.value;
    el.innerHTML = html;
    if (prev && [...el.options].some(o => o.value === prev)) el.value = prev;
    else if (fallback != null && [...el.options].some(o => o.value === fallback)) el.value = fallback;
  };

  // L1 hard rule: Video & Image exclude Viggle Remake checkpoints; Video & Swap exclude image-only checkpoints
  fillKeep('pvCkpt', optDit(videoDits, '自动选择最佳视频底座'), 'auto');
  fillKeep('psCkpt', optDit(swapDits, '自动匹配当前换人/编辑底座'), 'auto');
  fillKeep('piCkpt', optDit(imgDits, '自动（默认优先 H3-Image，未装时自动降级视频底座）'), 'auto');

  const teHtml = `<option value="">默认 Qwen3-VL 32B INT8</option>` +
    tes.map(t => `<option value="${esc(t.filename)}">${esc(t.label)} (${t.size_gb}G)</option>`).join('');
  fillKeep('pvTextEnc', teHtml, '');
  fillKeep('psTextEnc', teHtml, '');
  fillKeep('piTextEnc', teHtml, '');

  const vaeHtml = `<option value="auto">自动（优先 Ostris 2D 去网格）</option>` +
    vaes.map(v => `<option value="${esc(v.filename)}">${esc(v.label)}</option>`).join('') +
    `<option value="off">关闭（回退 3D Video VAE）</option>`;
  fillKeep('piImgVae', vaeHtml, 'auto');

  const dwdHtml = `<option value="">不使用 DWD</option>` +
    dwds.map(d => `<option value="${esc(d.filename)}" data-i18n-skip>${esc(d.filename)}</option>`).join('');
  fillKeep('pvDwd', dwdHtml, '');

  const cleanLoras = loras.filter(l => l.role !== 'codecopsd' && l.role !== 'dwd_adapter');
  fillKeep('pvLora2', `<option value="">无副 LoRA</option>` + cleanLoras.map(l => `<option value="${esc(l.filename)}" data-i18n-skip>${esc(l.filename)}</option>`).join(''), '');
  ['video', 'swap', 'image'].forEach(k => renderExtraLoras(k));

  const lus = (m.available_latent_upscalers || []).map(normModel);
  const has3d = lus.some(u => u.variant === '3d_conv_v1' || !String(u.filename || '').toLowerCase().includes('lms'));
  const hasLms = lus.some(u => u.variant === 'lms_v01' || String(u.filename || '').toLowerCase().includes('lms'));
  const extraLus = lus.filter(u => {
    const fn = String(u.filename || '').toLowerCase();
    return fn !== 'minimax_h3_latent_upscaler_3d_conv_v1_bf16.safetensors'
      && fn !== 'minimax_h3_latent_upscaler_3d_conv_v1_fp16.safetensors'
      && fn !== 'h3_upscaler_lms_v0.1.safetensors'
      && fn !== 'h3_upscaler_lms_v0.1_fp32.safetensors';
  });
  const luHtml = `<option value="off">关闭</option><option value="auto">自动选择已装二采模型</option>`
    + `<option value="3d_conv_v1">H3 3D-Conv v1 · 自然通用${has3d ? ' · 已就绪' : ' (未下载)'}</option>`
    + `<option value="lms_v01">H3 LMS v0.1 · 锐度增强${hasLms ? ' · 已就绪' : ' (未下载)'}</option>`
    + extraLus.map(u => `<option value="${esc(u.filename)}" data-i18n-skip>${esc(u.filename)} (${u.size_gb}G)</option>`).join('');
  fillKeep('pvLatentUpscaler', luHtml, state.video.latentUpscaler || 'off');
  fillKeep('psLatentUpscaler', luHtml, state.swap.latentUpscaler || 'off');
  const bLuHtml = `<option value="off">关闭（标准单段直出）</option>`
    + `<option value="3d_conv_v1">H3 3D-Conv v1 · 2× 潜空间二采（自然通用）${has3d ? ' · 已就绪' : ' (未下载)'}</option>`
    + `<option value="lms_v01">H3 LMS v0.1 · 2× 潜空间二采（锐度增强）${hasLms ? ' · 已就绪' : ' (未下载)'}</option>`
    + extraLus.map(u => `<option value="${esc(u.filename)}" data-i18n-skip>${esc(u.filename)} (${u.size_gb}G)</option>`).join('');
  fillKeep('bVidLatentUpscaler', bLuHtml, state.video.latentUpscaler || 'off');
  fillKeep('bSwapLatentUpscaler', bLuHtml, state.swap.latentUpscaler || 'off');

  const cns = (m.available_controlnets || []).map(normModel);
  const cnHtml = `<option value="off">关闭</option><option value="auto">自动选最佳 ControlNet v2</option>` +
    cns.map(c => `<option value="${esc(c.filename)}" data-i18n-skip>${esc(c.filename)} (${c.size_gb}G)</option>`).join('');
  fillKeep('pvControlnet', cnHtml, state.video.controlnet || 'off');
  fillKeep('psControlnet', cnHtml, state.swap.controlnet || 'off');

  ['video', 'swap', 'image'].forEach(k => renderDialList(k));
  renderControlUi('video');
  renderControlUi('swap');

  populateRefmodSelects();
  renderShotCards();
  refreshCompatibilitySelects();
  _refreshChainedUpscaleUi('video');
  _refreshChainedUpscaleUi('swap');
  updateImgEngineBadge();
  syncBeginnerRecipeSelect();
  schedulePreview();
}

function renderExtraLoras(kind) {
  const boxId = kind === 'video' ? 'pvExtraLorasList' : (kind === 'swap' ? 'psExtraLorasList' : 'piExtraLorasList');
  const box = document.getElementById(boxId);
  if (!box) return;
  const list = state[kind]?.extraLoras || [];
  const cleanLoras = (appStatus?.models?.available_loras || []).filter(l => l.role !== 'codecopsd' && l.role !== 'dwd_adapter');
  if (!list.length) {
    box.innerHTML = '';
    return;
  }
  box.innerHTML = list.map((item, idx) => {
    const curFile = String(item?.file || '');
    const curKnown = cleanLoras.some(l => l.filename === curFile);
    const optsHtml = `<option value="">选择 LoRA...</option>`
      + (curFile && !curKnown ? `<option value="${esc(curFile)}" selected data-i18n-skip>${esc(curFile)}</option>` : '')
      + cleanLoras.map(l => `<option value="${esc(l.filename)}"${l.filename === curFile ? ' selected' : ''} data-i18n-skip>${esc(l.filename)}</option>`).join('');
    const curMode = String(item?.mode || 'auto');
    const strVal = item?.strength != null ? item.strength : 0.8;
    const curSigma = String(item?.sigma || '');
    const curBlocks = String(item?.blocks || '');
    return `
      <div style="display:flex;flex-direction:column;gap:4px;">
        <div style="display:flex;gap:5px;align-items:center;">
          <select style="flex:1;" onchange="updateExtraLora('${kind}',${idx},'file',this.value)">${optsHtml}</select>
          <input type="number" class="mono" value="${esc(strVal)}" step="0.1" min="0" max="2.0" style="width:58px;" title="LoRA 强度" oninput="updateExtraLora('${kind}',${idx},'strength',this.value)" />
          <select style="width:82px;" title="LoRA 挂载模式" onchange="updateExtraLora('${kind}',${idx},'mode',this.value)">
            <option value="auto"${curMode === 'auto' ? ' selected' : ''}>auto</option>
            <option value="branch"${curMode === 'branch' ? ' selected' : ''}>branch</option>
            <option value="fold"${curMode === 'fold' ? ' selected' : ''}>fold</option>
            <option value="ref"${curMode === 'ref' ? ' selected' : ''}>ref</option>
          </select>
          <button type="button" class="btn btn-sm" onclick="removeExtraLora('${kind}',${idx})" title="移除此 LoRA">×</button>
        </div>
        <div style="display:flex;gap:5px;align-items:center;">
          <span class="mono" style="font-size:11px;color:var(--muted);flex:none;">sigma</span>
          <input type="text" class="mono" value="${esc(curSigma)}" placeholder="0.76..1.0" title="sigma gate (lo..hi, 0..1; requires branch; auto uses branch)" style="flex:1;min-width:0;" oninput="updateExtraLora('${kind}',${idx},'sigma',this.value)" />
          <span class="mono" style="font-size:11px;color:var(--muted);flex:none;">blocks</span>
          <input type="text" class="mono" value="${esc(curBlocks)}" placeholder="0..41" title="blocks filter (e.g. 0..41 or 0,5..12; range 0..255)" style="flex:1;min-width:0;" oninput="updateExtraLora('${kind}',${idx},'blocks',this.value)" />
        </div>
      </div>`;
  }).join('');
}

function addExtraLora(kind, item = null) {
  if (!state[kind]) return;
  if (!Array.isArray(state[kind].extraLoras)) state[kind].extraLoras = [];
  state[kind].extraLoras.push({
    file: String(item?.file || ''),
    strength: item?.strength != null ? Math.max(0, Math.min(2, numOr(item.strength, 0.8))) : 0.8,
    mode: String(item?.mode || 'auto'),
    sigma: String(item?.sigma || ''),
    blocks: String(item?.blocks || ''),
  });
  if (kind === 'video') markProCustom();
  renderExtraLoras(kind);
  schedulePreview();
}

function updateExtraLora(kind, idx, field, val) {
  const row = state[kind]?.extraLoras?.[idx];
  if (!row) return;
  if (field === 'strength') row.strength = Math.max(0, Math.min(2, numOr(val, 0.8)));
  else if (field === 'mode') row.mode = String(val || 'auto');
  else if (field === 'sigma' || field === 'blocks') row[field] = String(val || '');
  else row.file = String(val || '');
  if (kind === 'video') markProCustom();
  schedulePreview();
}

function removeExtraLora(kind, idx) {
  if (!Array.isArray(state[kind]?.extraLoras)) return;
  state[kind].extraLoras.splice(idx, 1);
  if (kind === 'video') markProCustom();
  renderExtraLoras(kind);
  schedulePreview();
}

function _serializeExtraLoras(kind) {
  return (state[kind]?.extraLoras || [])
    .filter(x => x && String(x.file || '').trim() && String(x.file).trim().toLowerCase() !== 'none')
    .map(x => {
      const item = {
        file: String(x.file).trim(),
        strength: Math.max(0, Math.min(2, numOr(x.strength, 0.8))),
        mode: String(x.mode || 'auto'),
      };
      const sg = String(x.sigma || '').trim();
      const bl = String(x.blocks || '').trim();
      if (sg) item.sigma = sg;
      if (bl) item.blocks = bl;
      return item;
    });
}

function populateRefmodSelects() {
  const rms = appStatus?.models?.available_refmods || [];
  const html = rms.length
    ? `<option value="">选择已编译 RefMod (${rms.length})...</option>` +
      rms.map(r => `<option value="${esc(r.name)}" data-i18n-skip>${esc(r.name)} (${r.concept || 'latent'} · ${r.size_mb}M)</option>`).join('')
    : `<option value="">暂无已编译 RefMod（点右侧新建）</option>`;
  ['bsRefmodSel', 'psRefmodSel', 'bvRefmodSel', 'pvRefmodSel', 'biRefmodSel', 'piRefmodSel'].forEach(id => {
    const el = document.getElementById(id);
    if (el) el.innerHTML = html;
  });
  if (state.video.submode === 'shots') renderShotCards();
}

function refreshCompatibilitySelects() {
  const m = appStatus?.models || {};
  const dits = m.available_dit || [];
  const loras = m.available_loras || [];
  const cc = appStatus?.env?.doctor?.gpu_cc || 0;

  const fillKeep = (id, html, fallback) => {
    const el = document.getElementById(id);
    if (!el) return;
    const prev = el.value;
    el.innerHTML = html;
    const prevOpt = [...el.options].find(o => o.value === prev && !o.disabled);
    if (prevOpt) el.value = prev;
    else if (fallback != null && [...el.options].some(o => o.value === fallback && !o.disabled)) el.value = fallback;
    else el.value = el.options[0]?.value || '';
  };

  // Group LoRAs by matching role in BOTH Beginner & Pro!
  const vidRole = inferVideoTargetRoleJs();
  const vidLoraHtml = buildGroupedLoraHtml(loras, vidRole, true, false);
  fillKeep('bVidLora', vidLoraHtml, state.video.lora);
  fillKeep('pvLora', vidLoraHtml, state.video.lora);
  state.video.lora = document.getElementById('pvLora')?.value || 'auto';

  const swapLoraHtml = buildGroupedLoraHtml(loras, 'ref2va', true, false);
  fillKeep('bSwapLora', swapLoraHtml, state.swap.lora);
  fillKeep('psLora', swapLoraHtml, state.swap.lora);
  state.swap.lora = document.getElementById('psLora')?.value || 'auto';

  const imgCkpt = document.getElementById('piCkpt')?.value || 'auto';
  const isImgInpaint = state.image.submode === 'inpaint';
  const isNativeImg = !isImgInpaint && (imgCkpt === 'auto' ? !!m.has_h3_image_dit : imgCkpt.toLowerCase().includes('image'));
  const imgLoraHtml = isImgInpaint
    ? buildGroupedLoraHtml(loras, 'ref2va', true, false)
    : buildGroupedLoraHtml(loras, 'image', false, isNativeImg);
  fillKeep('bImgLora', imgLoraHtml, state.image.lora);
  fillKeep('piLora', imgLoraHtml, state.image.lora);
  state.image.lora = document.getElementById('piLora')?.value || (isImgInpaint ? 'auto' : 'none');

  // Enforce L0 + L2 quant & LoRA mode legal options for pvDitQuant / psDitQuant / pvLoraMode / pvVaeDec
  const applyQuantGates = (ckptSelId, quantSelId, loraModeSelId) => {
    const ckptVal = document.getElementById(ckptSelId)?.value || 'auto';
    const qSel = document.getElementById(quantSelId);
    const lmSel = loraModeSelId ? document.getElementById(loraModeSelId) : null;
    const explicit = ckptVal && ckptVal !== 'auto';
    const prec = explicit ? inferCkptPrecisionJs(ckptVal) : '';
    if (qSel) {
      for (const opt of qSel.options) {
        const v = opt.value;
        let dis = false;
        if ((v === 'nvfp4' || v === 'nvfp4a8') && cc > 0 && cc < 120) dis = true;
        if (explicit && v !== 'auto') {
          if (prec === 'nvfp4' && v !== 'nvfp4' && v !== 'nvfp4a8') dis = true;
          if (prec === 'int4' && v !== 'w4a8') dis = true;
          if (prec === 'int8' && v !== 'int8') dis = true;
          if (prec === 'bf16' && v !== 'bf16') dis = true;
        }
        opt.disabled = dis;
      }
      if (qSel.selectedOptions[0]?.disabled) qSel.value = 'auto';
    }
    if (lmSel) {
      const isLowbit = explicit && (prec === 'nvfp4' || prec === 'int4');
      for (const opt of lmSel.options) {
        opt.disabled = isLowbit && opt.value === 'fold';
      }
      if (lmSel.selectedOptions[0]?.disabled) lmSel.value = 'auto';
    }
  };
  applyQuantGates('pvCkpt', 'pvDitQuant', 'pvLoraMode');
  applyQuantGates('psCkpt', 'psDitQuant', null);

  const doc = appStatus?.env?.doctor || {};
  const caps = doc.tela_caps || {};

  // L0 + version gating for Attention quant (attn=fp4 requires Blackwell sm_120+ & tela >= 0.4.11)
  ['pvAttnQuant', 'psAttnQuant'].forEach(id => {
    const sel = document.getElementById(id);
    if (!sel) return;
    for (const opt of sel.options) {
      if (opt.value === 'fp4') opt.disabled = (cc > 0 && cc < 120) || caps.attn_fp4 === false;
      else opt.disabled = false;
    }
    if (sel.selectedOptions[0]?.disabled) sel.value = 'auto';
  });

  // L0 + version gating for Video VAE decode (int4 sm_86 only; int8:bf16 requires tela >= 0.4.16)
  ['pvVaeDec', 'psVaeDec'].forEach(id => {
    const vdSel = document.getElementById(id);
    if (!vdSel) return;
    for (const opt of vdSel.options) {
      if (opt.value === 'int4') opt.disabled = cc >= 90;
      else if (opt.value === 'fp16') opt.disabled = caps.vae_video_dec_fp16 === false;
      else if (opt.value === 'int8:bf16') opt.disabled = caps.vae_bf16 === false;
      else opt.disabled = false;
    }
    if (vdSel.selectedOptions[0]?.disabled) vdSel.value = 'int8';
  });

  // Version gating for DnA --ref-cache (requires tela >= 0.4.9)
  ['pvRefCache', 'psRefCache'].forEach(id => {
    const rcSel = document.getElementById(id);
    if (!rcSel) return;
    for (const opt of rcSel.options) {
      opt.disabled = caps.ref_cache === false && opt.value !== 'off';
    }
    if (rcSel.selectedOptions[0]?.disabled) rcSel.value = 'off';
  });

  // Version gating for v0.5.3+ / v0.5.5+ flow-matching samplers
  const pvSampSel = document.getElementById('pvSampler');
  if (pvSampSel) {
    for (const opt of pvSampSel.options) {
      const v = opt.value;
      if (v === 'res_2s') opt.disabled = caps.res_2s === false;
      else if (v === 'res_multistep') opt.disabled = caps.res_multistep === false;
      else if (v === 'unipc') opt.disabled = caps.unipc_sampler === false;
      else if (['euler_ancestral', 'dpmpp_2m', 'dpmpp_2m_sde', 'er_sde', 'dpmpp_3m_sde'].includes(v)) {
        opt.disabled = caps.multistep_samplers === false;
      }
    }
    if (pvSampSel.selectedOptions[0]?.disabled) pvSampSel.value = 'auto';
  }

  enforceManualFoolproofing();
}

function updateImgEngineBadge() {
  const m = appStatus?.models || {};
  const isInpaint = state.image.submode === 'inpaint';
  const ckpt = document.getElementById('piCkpt')?.value || 'auto';
  const isAuto = ckpt === 'auto';
  const dits = m.available_dit || [];
  const loras = m.available_loras || [];
  const hasRef2va = dits.some(d => String(d.role || '') === 'ref2va') || dits.some(d => /ref2v|singularity/i.test(String(d.filename || '')));
  const hasPika = loras.some(l => /pika/i.test(String(l.filename || '')) && ['ref2va', 'any'].includes(String(l.role || 'any')));
  const hasH3Img = !!m.has_h3_image_dit || dits.some(d => String(d.role || '') === 'image');
  const chipHtml = (label, ok, pkg, tip) =>
    `<button type="button" class="dep-chip ${ok ? 'ok' : 'miss'}" title="${esc(tip || '')}" onclick="openModelsHighlight('${pkg}')">${ok ? '✓' : '✗'} ${label} · ${ok ? '已下载' : '未下载'}</button>`;
  const chips = chipHtml('Ref2VA', hasRef2va, 'swap', 'Ref2VA 底座（局部重绘 / 换人）') +
    chipHtml('Pika LoRA', hasPika, 'swap', 'Pika 6步加速 LoRA') +
    chipHtml('H3-Image', hasH3Img, 'image', '原生 H3-Image 静帧底座');
  ['bImgDepChips', 'pImgDepChips'].forEach(id => { const box = document.getElementById(id); if (box) box.innerHTML = chips; });
  const hitsH3Img = !isInpaint && (isAuto ? hasH3Img : ckpt.toLowerCase().includes('image'));
  const hasAny = dits.length > 0;
  ['bImgEngineBadge', 'pImgEngineBadge'].forEach(id => {
    const el = document.getElementById(id);
    if (!el) return;
    if (isInpaint) {
      el.className = (hasRef2va && hasPika) ? 'badge b-green' : 'badge b-amber';
      el.textContent = (hasRef2va && hasPika) ? '局部重绘 · Ref2VA + Pika 就绪' : '局部重绘 · 缺少 Ref2VA 或 Pika（点下方依赖芯片下载）';
    } else if (hitsH3Img) {
      el.className = 'badge b-green';
      el.textContent = '默认原生 H3-Image · 6步 PDD';
    } else if (hasAny) {
      el.className = 'badge b-amber';
      el.textContent = isAuto ? '已自动降级：视频底座单帧' : '已手动指定：视频底座单帧';
    } else {
      el.className = 'badge b-red';
      el.textContent = '尚未安装生图模型';
    }
  });
  ['bImgEngineNote', 'pImgEngineNote'].forEach(id => {
    const el = document.getElementById(id);
    if (!el) return;
    if (isInpaint) {
      el.style.color = 'var(--blue)';
      el.innerHTML = '静帧局部重绘 / FaceFix 自动匹配 Ref2VA 底座 + Pika LoRA；蒙版规则：<b>白=重绘、黑=锁死</b>，换背景建议遮罩覆盖主体外轮廓并保留主体边缘 2–4px 羽化。<a href="javascript:void(0)" style="color:var(--blue);text-decoration:underline;margin-left:6px;" onclick="openModelsHighlight(\'swap\')">定位 Ref2VA + Pika 依赖</a>';
    } else if (hitsH3Img) {
      el.style.color = 'var(--ink-3)';
      el.innerHTML = '图像模式默认优先使用 <b>原生 H3-Image</b>（6 步极速 1–16MP）；仅在未安装 H3-Image 时才自动向下降级为视频底座出单帧。<a href="javascript:void(0)" style="color:var(--blue);text-decoration:underline;margin-left:6px;" onclick="openModelsHighlight(\'image\')">查看 H3-Image 依赖</a>';
    } else if (hasAny) {
      el.style.color = 'var(--amber)';
      el.innerHTML = isAuto
        ? '本机未检测到原生 H3-Image，已自动向下降级为视频底座单帧模式。<a href="javascript:void(0)" style="color:var(--blue);text-decoration:underline;margin-left:6px;" onclick="openModelsHighlight(\'image\')">去模型库下载 H3-Image</a>'
        : '当前已手动指定视频底座出单帧；如需 6 步 16MP 原生体验，请将主模型切回「自动（默认优先 H3-Image）」。';
    } else {
      el.style.color = 'var(--red)';
      el.innerHTML = '尚未安装生图底座，请打开「模型库」勾选 16MP 超清生图（原生 H3-Image）。<a href="javascript:void(0)" style="color:var(--blue);text-decoration:underline;margin-left:6px;" onclick="openModelsHighlight(\'image\')">打开模型库</a>';
    }
  });
}

/* ================= MODE, TASK & STAGE MOUNTING ================= */
function mountStage() {
  const host = document.getElementById(mode === 'beginner' ? 'begStageHost' : 'proStageHost');
  const other = document.getElementById(mode === 'beginner' ? 'proStageHost' : 'begStageHost');
  const tpl = document.getElementById('tplStage');
  if (!host || !other || !tpl) return;
  other.innerHTML = '';
  host.innerHTML = tpl.innerHTML;
  ['swap', 'video', 'image', 'upscale'].forEach(k => document.getElementById('st-' + k)?.classList.toggle('hidden', k !== task));
  try { initUpscaleCompareBindings(); } catch {}
  renderActiveStage();
  renderGallery();
}

function renderProRail() {
  const rails = {
    video: [
      ['01', '流派与底座', '配方 · DiT · LoRA', 'pv-1'],
      ['02', '素材与剧本', '参考 · AI写词 · 音轨', 'pv-2'],
      ['03', '画布与滑窗', '官方像素 · 长视频', 'pv-3'],
      ['04', '采样与防冲突', 'Sigmas · Spark · 实验', 'pv-4'],
      ['05', '潜空间二采', '3D-Conv · LMS · SelfLift', 'pv-5'],
      ['06', '像素超分', 'RelayVSR · SeedVR2 · 直出', 'pv-6']
    ],
    swap: [
      ['01', '换人/编辑引擎', 'Ref2VA · Viggle · 缓存', 'ps-1'],
      ['02', '素材与指令', '角色 · 锚点 · AI识别', 'ps-2'],
      ['03', '画幅与防爆', '滑窗 · 试片 · 羽化VAE', 'ps-3'],
      ['04', '潜空间二采', '3D-Conv · LMS · SelfLift', 'ps-4'],
      ['05', '像素超分', 'RelayVSR · SeedVR2 · 直出', 'ps-5']
    ],
    image: [
      ['01', '生图底座', 'H3-Image · 2D VAE', 'pi-1'],
      ['02', '画面与参考图', 'AI写词 · 1–9张合拍', 'pi-2'],
      ['03', '像素与采样', '4K/5K · 步数 · 种子', 'pi-3'],
      ['04', '高清超分', 'RelayVSR · SeedVR2 · 直出', 'pi-4']
    ],
    upscale: [
      ['01', '输入与引擎', 'RelayVSR · SeedVR2', 'pu-1'],
      ['02', '画质与分块', 'detail · tile · 编码', 'pu-2']
    ]
  }[task] || [];
  document.getElementById('proRail').innerHTML = `<div class="rail-cap">管线执行顺序</div>` + rails.map(r => `
    <button type="button" class="rail-btn" data-step="${r[3]}" title="${esc(r[1] + ' · ' + r[2])}" onclick="expandStep('${r[3]}')">
      <span class="rail-num mono">${r[0]}</span>
      <div><div class="rail-t">${r[1]}</div><div class="rail-s">${r[2]}</div></div>
    </button>`).join('');
  syncRailFromDom();
  updateStepSummaries();
  syncLayoutStickyOffsets();
}

const DEFAULT_STEP = { swap: 'ps-2', video: 'pv-2', image: 'pi-2', upscale: 'pu-1' };

function stepCardsOf(taskKey) {
  const box = document.getElementById('p-' + taskKey);
  return box ? Array.from(box.children).filter(c => c.classList.contains('card')) : [];
}

function syncRailActive(id) {
  document.querySelectorAll('#proRail .rail-btn').forEach(b => {
    b.classList.toggle('active', b.dataset.step === id);
  });
}

function syncRailFromDom() {
  const open = stepCardsOf(task).find(c => !c.classList.contains('collapsed'));
  syncRailActive(open ? open.id : '');
}

function expandStep(id, doScroll = true) {
  const card = document.getElementById(id);
  if (!card) return;
  const box = card.parentElement;
  Array.from(box.children).forEach(c => {
    if (c.classList.contains('card')) c.classList.toggle('collapsed', c.id !== id);
  });
  syncRailActive(id);
  updateStepSummaries();
  if (doScroll) card.scrollIntoView({ behavior: 'smooth', block: 'start' });
}

function resetSteps(taskKey) {
  const def = DEFAULT_STEP[taskKey];
  if (!def) return;
  stepCardsOf(taskKey).forEach(c => c.classList.toggle('collapsed', c.id !== def));
  syncRailFromDom();
  updateStepSummaries();
  syncLayoutStickyOffsets();
}

function setCardSummary(cardId, text) {
  const card = document.getElementById(cardId);
  if (!card) return;
  const hd = card.querySelector(':scope > .pipe-hd');
  if (!hd) return;
  let pill = hd.querySelector(':scope > .step-sum');
  if (!pill) {
    pill = document.createElement('span');
    pill.className = 'step-sum mono';
    hd.appendChild(pill);
  }
  pill.textContent = text || '';
}

function updateStepSummaries() {
  // Swap cards
  const engLbl = state.swap.engine === 'viggle_edit' ? 'Viggle Edit' : (state.swap.engine === 'viggle_swap' ? 'Viggle 6步' : 'Ref2VA');
  const psCkpt = document.getElementById('psCkpt')?.value || 'auto';
  const swDialCnt = (state.swap.dials || []).length;
  setCardSummary('ps-1', `${engLbl} · ${psCkpt === 'auto' ? 'Auto' : psCkpt.slice(0, 18)}${swDialCnt ? ` · Dial×${swDialCnt}` : ''}`);
  const swapMatParts = [];
  swapMatParts.push(state.swap.rolePath ? '参考图 ✓' : '缺参考图');
  swapMatParts.push(state.swap.vidPath ? (state.swap.vidMeta?.duration ? `原片 ${state.swap.vidMeta.duration}s` : '原视频 ✓') : '缺原视频');
  if (state.swap.extraRefs?.length) swapMatParts.push(`+${state.swap.extraRefs.length}图`);
  if (state.swap.controlnet && state.swap.controlnet !== 'off') swapMatParts.push('CN');
  setCardSummary('ps-2', swapMatParts.join(' · '));
  setCardSummary('ps-3', `${state.swap.aspect === 'custom' ? getActiveCanvasSize('swap') : (state.swap.aspect || 'auto')} · ${state.swap.aspect === 'custom' ? '自定义' : (state.swap.mp || '0.5') + 'MP'} · ${state.swap.durMode === 'preview_5s' ? '5s试片' : '全长'}`);
  const swPipe = _calcPipelineSizeInfo('swap');
  setCardSummary('ps-4', swPipe.luEnabled ? `${swPipe.luLabel} ${swPipe.luScale}× → ${swPipe.stage2Size}` : `关闭 · ${swPipe.baseSize}`);
  setCardSummary('ps-5', swPipe.upEnabled ? `${swPipe.upLabel} ${swPipe.upScale}× → ${swPipe.finalSize}` : `关闭 · ${swPipe.stage2Size}`);

  // Video cards
  const activeR = recipes.find(r => r.id === activeRecipeId);
  const pvCkpt = document.getElementById('pvCkpt')?.value || 'auto';
  const vidDialCnt = (state.video.dials || []).length;
  setCardSummary('pv-1', (activeR ? I18n.protect(activeR.short_name || activeR.name) : (pvCkpt === 'auto' ? 'Auto' : I18n.protect(pvCkpt.slice(0, 22)))) + (vidDialCnt ? ` · Dial×${vidDialCnt}` : ''));
  const vidParts = [];
  if (state.video.submode === 'multiref') vidParts.push(`多参 ${(state.video.multiItems || []).length}项`);
  else if (state.video.submode === 'fl2va') vidParts.push(`首尾帧 ${(state.video.firstPath ? 1 : 0) + (state.video.lastPath ? 1 : 0)}/2`);
  else if (state.video.submode === 'shots') {
    const shCnt = (state.video.shots || []).length;
    const imgCnt = (state.video.firstPath ? 1 : 0) + (state.video.lastPath ? 1 : 0)
      + (state.video.shots || []).filter(s => s.first_frame || s.last_frame).length;
    vidParts.push(`故事板 ${shCnt}镜` + (imgCnt ? ` · ${imgCnt}图` : ''));
  }
  else vidParts.push(state.video.singlePath ? '单图 ✓' : '纯文生');
  if (state.video.submode !== 'shots') vidParts.push(state.video.prompt?.trim() ? '提示词 ✓' : '待写词');
  if (state.video.controlnet && state.video.controlnet !== 'off') vidParts.push('CN');
  setCardSummary('pv-2', vidParts.join(' · '));
  const vSize = getActiveCanvasSize('video');
  setCardSummary('pv-3', `${vSize ? vSize + ' · ' : ''}${state.video.aspect === 'custom' ? '自定义' : state.video.mp + 'MP'} · ${state.video.seconds}s`);
  const pvSamp = document.getElementById('pvSampler')?.value || 'auto';
  const pvSteps = Number(document.getElementById('pvSteps')?.value || 0);
  const pvKnotsRaw = (document.getElementById('pvKnots')?.value || '').trim();
  const pvKnotPts = pvKnotsRaw ? pvKnotsRaw.split(/[\s,，]+/).filter(Boolean).length : 0;
  const pvPreviewSteps = lastPreviewPlan?.step_desc || lastPreviewPlan?.effective?.step_desc || '';
  const pvStepTxt = pvKnotPts >= 2 ? `${pvKnotPts - 1}步(Sigmas)` : (pvSteps > 0 ? `${pvSteps}步` : (pvPreviewSteps && pvPreviewSteps !== '自动步' ? pvPreviewSteps : '自动步'));
  const pvCfg = document.getElementById('pvCfg')?.value || '1.0';
  setCardSummary('pv-4', `${pvSamp} · ${pvStepTxt} · CFG ${pvCfg}`);
  const vidPipe = _calcPipelineSizeInfo('video');
  setCardSummary('pv-5', vidPipe.luEnabled ? `${vidPipe.luLabel} ${vidPipe.luScale}× → ${vidPipe.stage2Size}` : `关闭 · ${vidPipe.baseSize}`);
  setCardSummary('pv-6', vidPipe.upEnabled ? `${vidPipe.upLabel} ${vidPipe.upScale}× → ${vidPipe.finalSize}` : `关闭 · ${vidPipe.stage2Size}`);

  // Image cards
  const piCkpt = document.getElementById('piCkpt')?.value || 'auto';
  setCardSummary('pi-1', piCkpt === 'auto' ? 'H3-Image · Auto' : piCkpt.slice(0, 22));
  const imgRefsCnt = (state.image.refs || []).length;
  setCardSummary('pi-2', `${imgRefsCnt ? `参考 ${imgRefsCnt}图 · ` : ''}${state.image.prompt?.trim() ? '提示词 ✓' : '待写词'}`);
  const iSize = getActiveCanvasSize('image');
  const iSrcMode = state.image.aspect === 'source' || state.image.mp === 'source';
  setCardSummary('pi-3', iSrcMode ? `${state.image.aspect === 'source' ? '跟随参考图比例' : state.image.aspect} · ${state.image.mp === 'source' ? '跟随参考图像素' : (state.image.mp || '4mp').toUpperCase()}` : `${iSize ? iSize + ' · ' : ''}${state.image.aspect === 'custom' ? '自定义' : (state.image.mp || '4mp').toUpperCase()}`);
  const imgUp = _calcUpscaledSizeLabel('image');
  setCardSummary('pi-4', imgUp.enabled ? `${imgUp.engLabel} ${imgUp.scale}× → ${imgUp.outSize}` : `关闭 · ${imgUp.baseSize}`);

  // Upscale cards
  const u = state.upscale;
  setCardSummary('pu-1', `${u.inputName ? I18n.protect(u.inputName.slice(0, 14)) : '未选输入'} · ${u.upscaler} · ${u.scale}×`);
  setCardSummary('pu-2', `${String(u.quant || 'int8').toUpperCase()} · ${String(u.upscaler || '').startsWith('relay') ? `detail=${u.detail}` : `fix=${u.colorFix}`}`);
}

document.addEventListener('click', (e) => {
  // Q9：以 data-* 属性 + 事件委托替代把用户可控字符串拼进内联 onclick 的 JS 字面量。
  const rmBtn = e.target.closest('[data-refmod-delete]');
  if (rmBtn) {
    deleteRefmodByName(rmBtn.getAttribute('data-refmod-delete') || '');
    return;
  }
  const dirBtn = e.target.closest('[data-mgr-dir]');
  if (dirBtn) {
    const dirInp = document.getElementById('mgrDirInput');
    if (dirInp) dirInp.value = dirBtn.getAttribute('data-mgr-dir') || '';
    return;
  }
  const hd = e.target.closest('#proView .card > .pipe-hd');
  if (!hd) return;
  const op = e.target.closest('button, a, select, input, summary, label');
  if (op && hd.contains(op)) return;
  const card = hd.parentElement;
  if (card.classList.contains('collapsed')) {
    expandStep(card.id, false);
  } else {
    card.classList.add('collapsed');
    syncRailFromDom();
    updateStepSummaries();
  }
});

function setMode(m, persist = false) {
  mode = m;
  document.getElementById('btn-beg').classList.toggle('active', m === 'beginner');
  document.getElementById('btn-pro').classList.toggle('active', m === 'pro');
  document.getElementById('beginnerView').classList.toggle('hidden', m !== 'beginner');
  document.getElementById('proView').classList.toggle('hidden', m !== 'pro');
  mountStage();
  ['swap', 'video', 'image'].forEach(k => renderRefmodLists(k));
  renderShotCards();
  renderUpscaleDrops();
  if (m === 'pro') { renderProRail(); renderRecipePills(); drawSig(); resetSteps(task); }
  syncBeginnerRecipeSelect();
  updateBeginnerSyncBanner();
  schedulePreview(true);
  syncLayoutStickyOffsets();
  if (persist) apiJson('/api/settings', { method: 'POST', body: JSON.stringify({ user_ui_mode: m }) }).catch(() => {});
  emitAppEvent('mode-change', { mode: m, task });
}

function getSwapCtaLabel() {
  if (state.swap.engine === 'viggle_swap') return '开始 Viggle 换人';
  if (state.swap.engine === 'viggle_edit') return '开始 Viggle 视频编辑';
  return '开始人物替换';
}

function setTask(t) {
  pauseAllStageVideos();
  task = t;
  ['swap', 'video', 'image', 'upscale'].forEach(k => {
    document.getElementById('tab-' + k)?.classList.toggle('active', k === t);
    document.getElementById('b-' + k)?.classList.toggle('hidden', k !== t);
    document.getElementById('p-' + k)?.classList.toggle('hidden', k !== t);
  });
  const ctas = { swap: engineTr(getSwapCtaLabel()), video: engineTr('开始生成有声视频'), image: engineTr('生成超清大图'), upscale: engineTr('开始原生高清超分') };
  document.getElementById('bCta').textContent = ctas[t] || engineTr('开始生成');
  document.getElementById('pCta').textContent = ctas[t] || engineTr('开始生成');
  mountStage();
  if (mode === 'pro') { renderProRail(); resetSteps(t); }
  syncBatchUiFromState();
  updateBeginnerSyncBanner();
  schedulePreview(true);
  syncLayoutStickyOffsets();
  emitAppEvent('task-change', { task: t, mode });
}

function syncBatchField(field, val) {
  const cur = state[task];
  if (!cur) return;
  if (field === 'count') cur.batchCount = Math.max(1, Math.min(10, Number(val) || 1));
  else if (field === 'seedMode') cur.batchSeedMode = ['random', 'increment', 'same'].includes(val) ? val : 'random';
  else if (field === 'outName') cur.outName = String(val || '');
  else if (field === 'outDir') {
    const dir = String(val || '').trim();
    ['swap', 'video', 'image', 'upscale'].forEach(k => { if (state[k]) state[k].outDir = dir; });
    try { localStorage.setItem('tela.ui.outDir', dir); } catch {}
  }
  syncBatchUiFromState();
}

function syncBatchUiFromState() {
  const cur = state[task];
  if (!cur) return;
  const cnt = Math.max(1, Math.min(10, Number(cur.batchCount) || 1));
  const sm = cur.batchSeedMode || 'random';
  const out = cur.outName || '';
  const outDir = cur.outDir || '';
  ['bBatchCount', 'pBatchCount'].forEach(id => { const el = document.getElementById(id); if (el) el.value = String(cnt); });
  ['bBatchSeedMode', 'pBatchSeedMode'].forEach(id => { const el = document.getElementById(id); if (el) el.value = sm; });
  ['bBatchSeedWrap', 'pBatchSeedWrap'].forEach(id => { const el = document.getElementById(id); if (el) el.classList.toggle('hidden', cnt <= 1); });
  ['bOutName', 'pOutName'].forEach(id => { const el = document.getElementById(id); if (el && el.value !== out) el.value = out; });
  ['bOutDir', 'pOutDir'].forEach(id => { const el = document.getElementById(id); if (el && el.value !== outDir) el.value = outDir; });
}

async function pickOutputDir() {
  try {
    const invoke = window.__TAURI__?.core?.invoke || window.__TAURI__?.invoke;
    let picked = '';
    if (typeof invoke === 'function') {
      picked = await invoke('api_pick_folder') || '';
    } else {
      const res = await apiJson('/api/pick-folder', { method: 'POST', headers: { 'Accept-Language': I18n.language } });
      picked = (res && res.path) || '';
    }
    if (picked) syncBatchField('outDir', picked);
  } catch {}
}

function setSwapEngine(eng, opts = {}) {
  const prevEng = state.swap.engine || 'ref2va';
  const nextEng = ['ref2va', 'viggle_swap', 'viggle_edit'].includes(eng) ? eng : 'ref2va';
  state.swap.engine = nextEng;
  const isRemake = nextEng === 'viggle_swap' || nextEng === 'viggle_edit';
  const isEdit = nextEng === 'viggle_edit';

  document.querySelectorAll('#bSwapEngineSeg .seg-item, #pSwapEngineSeg .seg-item').forEach(b => {
    b.classList.toggle('active', b.dataset.val === nextEng);
  });
  const toggleEl = (id, hide) => { const el = document.getElementById(id); if (el) el.classList.toggle('hidden', !!hide); };
  toggleEl('bSwapExtraWrap', !isRemake);
  toggleEl('bSwapRef2vaFields', isEdit);
  toggleEl('bSwapEditFields', !isEdit);
  toggleEl('bSwapPinsRow', !isRemake);
  toggleEl('psPinsRow', !isRemake);
  toggleEl('bSwapBlurWrap', isEdit);
  toggleEl('bSwapLoraWrap', isRemake);
  toggleEl('bSwapOptsRow', isEdit);
  const bOptsRow = document.getElementById('bSwapOptsRow');
  if (bOptsRow) bOptsRow.className = isEdit ? 'hidden' : (isRemake ? '' : 'g2');
  toggleEl('psLoraWrap', isRemake);
  toggleEl('psRefTokensWrap', isRemake);
  const ckRow = document.getElementById('psCkptLoraRow');
  if (ckRow) ckRow.className = isRemake ? '' : 'g2';
  const encRow = document.getElementById('psEncCacheRow');
  if (encRow) encRow.className = isRemake ? 'g2' : 'g3';
  toggleEl('psRef2vaDescWrap', isEdit);
  toggleEl('psSwapFlagsRow', isEdit);
  toggleEl('psResetPromptBtn', isEdit);
  toggleEl('bSwapWatchPromptBtn', isEdit);
  toggleEl('psWatchPromptBtn', isEdit);
  toggleEl('bSwapDetectCutsBtn', isEdit);
  toggleEl('pSwapDetectCutsBtn', isEdit);

  const bT2 = document.getElementById('bSwapStep2Title');
  if (bT2) bT2.textContent = engineTr(isEdit ? '描述视频修改与关键帧锚定' : (isRemake ? '描述新角色（可选关键帧锚定）' : '告诉 AI 怎么换'));
  const pT2 = document.getElementById('psStep2Title');
  if (pT2) pT2.textContent = engineTr(isEdit ? '编辑参考帧、原视频与编辑指令' : '角色图、原视频与定向指令');
  const pPL = document.getElementById('psPromptLabel');
  if (pPL) pPL.textContent = engineTr(isEdit ? '视频编辑指令（必填，直接送入 Viggle Edit）' : '最终换人提示词（可自定义微调）');

  if (task === 'swap') {
    const lbl = engineTr(getSwapCtaLabel());
    const bCta = document.getElementById('bCta');
    const pCta = document.getElementById('pCta');
    if (bCta) bCta.textContent = lbl;
    if (pCta) pCta.textContent = lbl;
  }

  if (!opts.preserveMp && prevEng !== nextEng) {
    if (isRemake && state.swap.mp === '0.98') {
      state.swap.mp = '0.57';
      const bMp = document.getElementById('bSwapMp');
      const pMp = document.getElementById('pSwapMp');
      if (bMp) bMp.value = '0.57';
      if (pMp) pMp.value = '0.57';
    } else if (!isRemake && (state.swap.mp === '0.38' || state.swap.mp === '0.57')) {
      state.swap.mp = '0.98';
      const bMp = document.getElementById('bSwapMp');
      const pMp = document.getElementById('pSwapMp');
      if (bMp) bMp.value = '0.98';
      if (pMp) pMp.value = '0.98';
    }
  }

  if (!expertOverride && !opts.preserveCkpt) {
    const ckEl = document.getElementById('psCkpt');
    const ckVal = (ckEl?.value || 'auto').toLowerCase();
    if (ckEl && ckVal !== 'auto') {
      const ckIsRemake = ckVal.includes('viggle') || ckVal.includes('remake');
      const ckIsEdit = ckIsRemake && ckVal.includes('edit');
      if ((isRemake && !ckIsRemake) || (!isRemake && ckIsRemake) || (nextEng === 'viggle_edit' && !ckIsEdit) || (nextEng === 'viggle_swap' && ckIsEdit)) {
        ckEl.value = 'auto';
      }
    }
  }

  const aspShow = state.swap.aspect === 'auto' ? (state.swap.vidMeta?.suggested_aspect || '9:16') : state.swap.aspect;
  const px = getActiveCanvasSize('swap');
  const bPx = document.getElementById('bSwapPxLbl');
  const pPx = document.getElementById('pSwapSizePill');
  if (bPx) bPx.textContent = px;
  if (pPx) pPx.textContent = `${state.swap.aspect === 'auto' ? '自动(' + aspShow + ')' : (state.swap.aspect === 'custom' ? '自定义' : aspShow)} · ${px}`;
  _refreshCustomSizeUi('swap');

  renderSwapDrops();
  renderSwapExtraList();
  updateSwapPinsHint();
  updateSwapCustomPreview();
  refreshCompatibilitySelects();
  _refreshChainedUpscaleUi('swap');
  if (!opts.silent) schedulePreview(true);
}

function updateSwapPinsHint() {
  const clipDur = state.swap.durMode === 'preview_5s' ? 5.0 : (state.swap.vidMeta?.duration || 15.0);
  const estF = Math.max(1, Math.round(clipDur * 24));
  const refCnt = Math.max(1, (state.swap.rolePath ? 1 : 0) + state.swap.extraRefs.length);
  const msg = `当前片段约 ${estF} 帧 (0..${estF - 1}) · 参考图 ${refCnt} 张（可填帧号或 none,0，留空=不锚定）`;
  ['bSwapPinsHint', 'psPinsHint'].forEach(id => {
    const el = document.getElementById(id);
    if (el) el.textContent = msg;
  });
}

/* ================= SHARED FIELD SYNC (BEGINNER <-> PRO) ================= */
function syncSwapField(field, val) {
  if (field === 'target') { state.swap.target = val; document.getElementById('bSwapTarget').value = val; document.getElementById('pSwapTarget').value = val; }
  if (field === 'role') { state.swap.roleDesc = val; document.getElementById('bSwapRoleDesc').value = val; document.getElementById('pSwapRoleDesc').value = val; }
  if (field === 'sceneNote') {
    state.swap.sceneNote = String(val ?? '');
    ['bSwapSceneNote', 'pSwapSceneNote'].forEach(id => {
      const el = document.getElementById(id);
      if (el && document.activeElement !== el && el.value !== state.swap.sceneNote) el.value = state.swap.sceneNote;
    });
  }
  if (field === 'turn') { state.swap.isTurnaround = !!val; document.getElementById('bSwapTurn').checked = !!val; document.getElementById('pSwapTurn').checked = !!val; }
  if (field === 'aspect') { state.swap.aspect = val; document.getElementById('bSwapAspect').value = val; document.getElementById('pSwapAspect').value = val; }
  if (field === 'mp') { state.swap.mp = val; document.getElementById('bSwapMp').value = val; document.getElementById('pSwapMp').value = val; }
  if (field === 'dur') {
    state.swap.durMode = val;
    document.getElementById('bSwapDur').value = val;
    document.getElementById('pSwapDur').value = val;
    document.getElementById('bSwapStartWrap').classList.toggle('hidden', val !== 'preview_5s');
  }
  if (field === 'start') { state.swap.startSec = numOr(val, 0); document.getElementById('bSwapStart').value = val; document.getElementById('pSwapStart').value = val; }
  if (field === 'pins') {
    state.swap.pins = String(val || '');
    const bP = document.getElementById('bSwapPins');
    const pP = document.getElementById('psPins');
    if (bP && bP.value !== state.swap.pins) bP.value = state.swap.pins;
    if (pP && pP.value !== state.swap.pins) pP.value = state.swap.pins;
  }
  if (field === 'keyframeUntil') {
    state.swap.keyframeUntil = Math.max(0, Math.min(1, numOr(val, 0.9)));
    const pKu = document.getElementById('psKeyframeUntil');
    if (pKu && document.activeElement !== pKu) pKu.value = state.swap.keyframeUntil;
  }
  if (field === 'customPrompt') {
    state.swap.customPrompt = String(val || '');
    const bE = document.getElementById('bSwapEditPrompt');
    const pE = document.getElementById('pSwapCustomPrompt');
    if (bE && bE.value !== state.swap.customPrompt) bE.value = state.swap.customPrompt;
    if (pE && pE.value !== state.swap.customPrompt) pE.value = state.swap.customPrompt;
  }
  if (field === 'lora') {
    state.swap.lora = val;
    document.getElementById('bSwapLora').value = val;
    document.getElementById('psLora').value = val;
    document.getElementById('bSwapLoraStr').classList.toggle('hidden', val === 'none');
  }
  if (field === 'loraStr') { state.swap.loraStr = numOr(val, 1.0); document.getElementById('bSwapLoraStr').value = val; document.getElementById('psLoraStr').value = val; }
  if (field === 'blur') {
    const bm = ['none', 'head_only', 'full_body'].includes(val) ? val : 'none';
    state.swap.blurMode = bm;
    const bB = document.getElementById('bSwapBlur');
    const pB = document.getElementById('psBlur');
    if (bB && bB.value !== bm) bB.value = bm;
    if (pB && pB.value !== bm) pB.value = bm;
  }

  const aspShow = state.swap.aspect === 'auto' ? (state.swap.vidMeta?.suggested_aspect || '9:16') : state.swap.aspect;
  const px = getActiveCanvasSize('swap');
  document.getElementById('bSwapPxLbl').textContent = px;
  document.getElementById('pSwapSizePill').textContent = `${state.swap.aspect === 'auto' ? '自动(' + aspShow + ')' : (state.swap.aspect === 'custom' ? '自定义' : aspShow)} · ${px}`;
  _refreshCustomSizeUi('swap');
  updateSwapPinsHint();
  updateSwapCustomPreview();
  _refreshChainedUpscaleUi('swap');
  refreshOom();
  updateCli();
}

function setSwapCharType(ct) {
  state.swap.charType = ct;
  document.querySelectorAll('#bSwapCharSeg .seg-item').forEach(b => b.classList.toggle('active', b.dataset.val === ct));
  document.getElementById('pSwapCharType').value = ct;
  updateSwapCustomPreview();
  updateCli();
}

function updateSwapCustomPreview() {
  // Only show hint placeholder when user has not hand-edited customPrompt
  if (state.swap.customPrompt) return;
  const el = document.getElementById('pSwapCustomPrompt');
  if (!el) return;
  if (state.swap.engine === 'viggle_edit') {
    el.placeholder = '输入视频编辑指令（如：移除山坡上的风力发电机，保持光照与镜头运动不变）...';
  } else {
    el.placeholder = `自动拼装（${document.getElementById('pSwapStyle')?.value === 'h3_6section' ? 'H3六段式' : 'Tela简洁单句'}）：${state.swap.roleDesc || '等待角色描述'}`;
  }
}
function resetSwapCustomPrompt() {
  state.swap.customPrompt = '';
  const bE = document.getElementById('bSwapEditPrompt');
  const pE = document.getElementById('pSwapCustomPrompt');
  if (bE) bE.value = '';
  if (pE) pE.value = '';
  updateSwapCustomPreview();
  toast('已恢复自动指令拼接');
}

function setImgSubmode(sub) {
  state.image.submode = sub === 'inpaint' ? 'inpaint' : 'standard';
  document.querySelectorAll('#bImgSubSeg .seg-item, #pImgSubSeg .seg-item').forEach(b => b.classList.toggle('active', b.dataset.val === state.image.submode));
  document.getElementById('bi-inp-box')?.classList.toggle('hidden', state.image.submode !== 'inpaint');
  document.getElementById('pi-inp-box')?.classList.toggle('hidden', state.image.submode !== 'inpaint');
  if (state.image.submode === 'inpaint' && state.image.lora === 'none') state.image.lora = 'auto';
  else if (state.image.submode === 'standard' && state.image.lora === 'auto') state.image.lora = 'none';
  updateImgEngineBadge();
  refreshCompatibilitySelects();
  schedulePreview();
}

function updateVidRefmodVisibility() {
  const hideRm = state.video.submode === 'shots' && state.video.shotsMode !== 'refmod';
  document.getElementById('bVidRefmodWrap')?.classList.toggle('hidden', hideRm);
  document.getElementById('pVidRefmodWrap')?.classList.toggle('hidden', hideRm);
}

function syncShotsFollowFirst(checked) {
  state.video.shotsFollowFirst = !!checked;
  ['bShotsFollowFirst', 'pShotsFollowFirst'].forEach(id => {
    const el = document.getElementById(id);
    if (el) el.checked = !!checked;
  });
  schedulePreview();
}

function syncShotsSplitExport(checked) {
  state.video.shotsSplitExport = !!checked;
  ['bShotsSplitExport', 'pShotsSplitExport'].forEach(id => {
    const el = document.getElementById(id);
    if (el) el.checked = !!checked;
  });
}

function _findSameFamilyLoraForRole(curLora, targetRole) {
  if (!curLora || curLora === 'auto' || curLora === 'none') return null;
  const fam = inferLoraFamilyJs(curLora);
  if (!['pika', 'pika_8step', 'anyflow2', 'lightx2v'].includes(fam)) return null;
  const loras = appStatus?.models?.available_loras || [];
  const exact = loras.find(l => (l.role === targetRole || l.role === 'any') && inferLoraFamilyJs(l.filename) === fam);
  if (exact) return exact.filename;
  if (fam === 'pika') {
    const anyPika = loras.find(l => (l.role === targetRole || l.role === 'any') && String(l.filename || '').toLowerCase().includes('pika'));
    return anyPika ? anyPika.filename : 'auto';
  }
  return 'auto';
}

function setShotsMode(m, opts = {}) {
  const sm = m === 'refmod' ? 'refmod' : 'frames';
  state.video.shotsMode = sm;
  document.querySelectorAll('#bShotsModeSeg .seg-item, #pShotsModeSeg .seg-item').forEach(b => {
    b.classList.toggle('active', b.dataset.val === sm);
  });
  document.getElementById('bShotsTopFrames')?.classList.toggle('hidden', sm !== 'frames');
  document.getElementById('pShotsTopFrames')?.classList.toggle('hidden', sm !== 'frames');
  const tipText = sm === 'refmod'
    ? '每镜可一次选多张图打包为 RefMod 并自动挂入该镜（不受首尾帧数量限制）。'
    : '每镜用文字描述切镜，可单独指定该镜首/尾帧或勾选承接上一镜。';
  ['bShotsModeTip', 'pShotsModeTip'].forEach(id => {
    const el = document.getElementById(id);
    if (el) el.textContent = tipText;
  });
  updateVidRefmodVisibility();
  if (!expertOverride) {
    const prevLora = state.video.lora;
    const role = inferVideoTargetRoleJs();
    const mapped = (prevLora && prevLora !== 'auto' && prevLora !== 'none' && ((role === 'fl2va' && prevLora.toLowerCase().includes('ref2v')) || (role === 'ref2va' && prevLora.toLowerCase().includes('fl2v'))))
      ? (_findSameFamilyLoraForRole(prevLora, role) || 'auto')
      : null;
    refreshCompatibilitySelects();
    if (mapped) syncVidField('lora', mapped, { silent: true });
  } else {
    refreshCompatibilitySelects();
  }
  renderShotCards();
  updateStepSummaries();
  if (!opts.silent) schedulePreview();
}

function setVidSubmode(sub) {
  state.video.submode = sub;
  document.querySelectorAll('#bVidSubSeg .seg-item, #pVidSubSeg .seg-item').forEach(b => b.classList.toggle('active', b.dataset.val === sub));
  const subHints = {
    standard: '适用：纯文生视频，或单张参考图延展生成（I2VA）。',
    multiref: '适用：同一角色/场景做连续长片，支持 9 图 + 16 视 + 16 音配合 || 分段一次成片。',
    fl2va: '适用：已有起始首帧图或结束尾帧图，精准控制起止画面过渡（I2VA / FL2VA / L2VA）。',
    inpaint: '适用：基于原视频底板（--canvas）与遮罩做局部替换或面部精修（保留原音轨）。',
    shots: '适用：按镜头卡片拆分脚本；支持逐镜单独抽卡（单抽本镜）、接上镜尾帧或整条自动拆镜导出。',
    dub: '适用：给已有视频无损换配音（画面 -c:v copy 不重编码，需 tela v0.5.21+）。',
    extend: '适用：在片尾继续生成若干帧实现音画无缝续写（需 tela v0.5.21+）。',
  };
  ['bVidSubmodeHint', 'pVidSubmodeHint'].forEach(hid => {
    const hEl = document.getElementById(hid);
    if (hEl) hEl.textContent = subHints[sub] || '';
  });
  const map = { std: 'standard', multi: 'multiref', fl: 'fl2va', inp: 'inpaint', shots: 'shots', dub: 'dub', extend: 'extend' };
  Object.keys(map).forEach(k => {
    document.getElementById('bv-' + k + '-box')?.classList.toggle('hidden', map[k] !== sub);
    document.getElementById('pv-' + k + '-box')?.classList.toggle('hidden', map[k] !== sub);
  });
  document.getElementById('bVidPromptCard')?.classList.toggle('hidden', sub === 'shots');
  document.getElementById('pVidPromptWrap')?.classList.toggle('hidden', sub === 'shots');
  updateVidRefmodVisibility();
  if (sub === 'shots') setShotsMode(state.video.shotsMode || 'frames', { silent: true });
  if (!expertOverride) {
    const wantRefCkpt = sub === 'multiref' || sub === 'inpaint' || (sub === 'shots' && state.video.shotsMode === 'refmod');
    const wantFlCkpt = sub === 'fl2va' || (sub === 'shots' && state.video.shotsMode !== 'refmod');
    const ckptEl = document.getElementById('pvCkpt');
    const ckptVal = ckptEl?.value || 'auto';
    if (ckptVal !== 'auto') {
      const ckptLow = ckptVal.toLowerCase();
      const isRef = ckptLow.includes('ref2v') || ckptLow.includes('singularity');
      if ((wantFlCkpt && isRef) || (wantRefCkpt && !isRef)) {
        ckptEl.value = 'auto';
        toast(wantFlCkpt ? '已自动切回 FL2VA 底座' : '已自动切回 Ref2VA 底座');
      }
    }
    const prevLora = state.video.lora;
    const role = inferVideoTargetRoleJs();
    const lLow = String(prevLora || '').toLowerCase();
    let mappedLora = null;
    if (prevLora && prevLora !== 'auto' && prevLora !== 'none' && ((role === 'fl2va' && lLow.includes('ref2v')) || (role === 'ref2va' && lLow.includes('fl2v')))) {
      mappedLora = _findSameFamilyLoraForRole(prevLora, role) || 'auto';
    }
    refreshCompatibilitySelects();
    if (mappedLora) {
      syncVidField('lora', mappedLora, { silent: true });
      schedulePreview(true);
      return;
    }
  } else {
    refreshCompatibilitySelects();
  }
  schedulePreview(true);
}

function alignSamplingForLora(val, silent = false) {
  if (expertOverride) return;
  const fam = inferLoraFamilyJs(val);
  const dwdEl = document.getElementById('pvDwd');
  if (dwdEl && fam !== 'none') dwdEl.value = '';
  const clearSparkOverrides = () => {
    document.getElementById('pvTau').value = '';
    document.getElementById('pvWarm').value = '';
    document.getElementById('pvMinRows').value = '';
  };
  if (fam === 'pika') {
    document.getElementById('pvSampler').value = 'lcm';
    document.getElementById('pvSteps').value = 0;
    document.getElementById('pvKnots').value = PIKA_6STEP_KNOTS;
    document.getElementById('pvShift').value = '';
    document.getElementById('pvCfg').value = 1.0;
    document.getElementById('pvStepCache').value = 'off';
    document.getElementById('pvSpark').value = 'on';
    clearSparkOverrides();
    activeRecipeId = 'builtin_pika6';
    state.video.proCustomized = false;
    if (!silent) toast('已联动对齐 Pika 6步 (LCM + 6步曲线 + 清空旧 warmup)');
  } else if (fam === 'pika_8step') {
    document.getElementById('pvSampler').value = 'euler';
    document.getElementById('pvSteps').value = 8;
    document.getElementById('pvKnots').value = '';
    document.getElementById('pvShift').value = '';
    document.getElementById('pvCfg').value = 1.0;
    document.getElementById('pvStepCache').value = 'off';
    document.getElementById('pvSpark').value = 'on';
    clearSparkOverrides();
    activeRecipeId = '';
    state.video.proCustomized = false;
  } else if (fam === 'lightx2v') {
    const is4 = String(val || '').toLowerCase().includes('4step');
    document.getElementById('pvSampler').value = 'euler';
    document.getElementById('pvSteps').value = is4 ? 4 : 8;
    document.getElementById('pvKnots').value = '';
    document.getElementById('pvShift').value = is4 ? '' : '6/3';
    document.getElementById('pvCfg').value = 1.0;
    document.getElementById('pvStepCache').value = 'off';
    document.getElementById('pvSpark').value = 'on';
    clearSparkOverrides();
    activeRecipeId = is4 ? '' : 'builtin_lightx2v8';
    state.video.proCustomized = false;
    if (!silent) toast(is4 ? '已联动对齐 ref2v_turbo 4步 (Euler + CFG 1.0)' : '已联动对齐 LightX2V / ref2v_turbo 8步 (Euler + Shift 6/3 + 清空旧 Sigmas)');
  } else if (fam === 'anyflow2') {
    document.getElementById('pvSampler').value = 'euler';
    document.getElementById('pvSteps').value = 4;
    document.getElementById('pvKnots').value = '';
    document.getElementById('pvShift').value = '12/3';
    document.getElementById('pvCfg').value = 1.0;
    document.getElementById('pvStepCache').value = 'off';
    document.getElementById('pvSpark').value = 'on';
    clearSparkOverrides();
    activeRecipeId = 'builtin_anyflow2';
    state.video.proCustomized = false;
    if (!silent) toast('已联动对齐 AnyFlow 2.0 4步 (Euler + Shift 12/3 + CFG 1.0)');
  } else if (fam === 'auto') {
    document.getElementById('pvSampler').value = 'auto';
    document.getElementById('pvSteps').value = 0;
    document.getElementById('pvKnots').value = '';
    document.getElementById('pvShift').value = '';
    document.getElementById('pvCfg').value = 1.0;
    document.getElementById('pvStepCache').value = 'off';
    document.getElementById('pvSpark').value = 'auto';
    clearSparkOverrides();
    activeRecipeId = '';
    state.video.proCustomized = false;
  } else if (fam === 'none') {
    const curSamp = document.getElementById('pvSampler').value;
    const curKnots = document.getElementById('pvKnots').value.trim();
    const knotCnt = curKnots ? curKnots.split(/[\s,，]+/).filter(Boolean).length - 1 : 0;
    const hasDwd = !!(dwdEl && dwdEl.value);
    const bakedCkpt = isBakedTurboCkptJs(document.getElementById('pvCkpt')?.value || '');
    if (!hasDwd && !bakedCkpt && (curSamp === 'lcm' || curSamp === 'piflow' || (knotCnt > 0 && knotCnt <= 8))) {
      document.getElementById('pvSampler').value = 'euler';
      document.getElementById('pvKnots').value = '';
      document.getElementById('pvSteps').value = 25;
      document.getElementById('pvShift').value = '';
      document.getElementById('pvStepCache').value = 'tea';
      clearSparkOverrides();
      activeRecipeId = 'builtin_native25_tea';
      state.video.proCustomized = false;
      if (!silent) toast('已关闭 LoRA，自动切回原生 25步 Euler + TeaCache');
    }
  }
  document.getElementById('pvNegWrap').classList.toggle('hidden', Number(document.getElementById('pvCfg').value || 1) <= 1);
  drawSig();
  renderRecipePills();
  syncBeginnerRecipeSelect();
  updateBeginnerSyncBanner();
}

function onVideoCkptChange() {
  refreshCompatibilitySelects();
  const ckpt = document.getElementById('pvCkpt')?.value || 'auto';
  const low = ckpt.toLowerCase();
  if (!expertOverride) {
    const dwdEl = document.getElementById('pvDwd');
    if (dwdEl && dwdEl.value && ckpt !== 'auto' && (low.includes('nvfp4') || low.includes('int4') || low.includes('ref2v') || low.includes('singularity'))) {
      dwdEl.value = '';
      toast('所选底座不支持 pi-H3 DWD，已自动关闭 DWD');
    }
    const role = inferVideoTargetRoleJs();
    const lLow = String(state.video.lora || '').toLowerCase();
    if ((role === 'fl2va' && lLow.includes('ref2v')) || (role === 'ref2va' && lLow.includes('fl2v'))) {
      syncVidField('lora', 'auto');
      return;
    }
  }
  state.video.proCustomized = true;
  updateBeginnerSyncBanner();
  schedulePreview();
}

function onSwapCkptChange() {
  const ckpt = (document.getElementById('psCkpt')?.value || 'auto').toLowerCase();
  if (!expertOverride && ckpt !== 'auto') {
    if (ckpt.includes('viggle') || ckpt.includes('remake')) {
      const wantEng = ckpt.includes('edit') ? 'viggle_edit' : 'viggle_swap';
      if (state.swap.engine !== wantEng) {
        setSwapEngine(wantEng, { preserveCkpt: true });
        return;
      }
    } else if (state.swap.engine !== 'ref2va') {
      setSwapEngine('ref2va', { preserveCkpt: true });
      return;
    }
  }
  refreshCompatibilitySelects();
  schedulePreview();
}

function onVideoDwdChange() {
  const dwdVal = document.getElementById('pvDwd')?.value || '';
  if (dwdVal && !expertOverride) {
    const dits = appStatus?.models?.available_dit || [];
    const fl2vaInt8 = dits.find(d => d.role === 'fl2va' && d.precision === 'int8');
    if (fl2vaInt8) document.getElementById('pvCkpt').value = fl2vaInt8.filename;
    syncVidField('lora', 'none', { skipAlign: true });
    document.getElementById('pvLora2').value = '';
    document.getElementById('pvDitQuant').value = 'auto';
    document.getElementById('pvSampler').value = 'piflow';
    document.getElementById('pvSteps').value = 4;
    document.getElementById('pvKnots').value = '';
    document.getElementById('pvShift').value = '';
    document.getElementById('pvCfg').value = 1.0;
    document.getElementById('pvNegWrap').classList.add('hidden');
    document.getElementById('pvStepCache').value = 'off';
    document.getElementById('pvSpark').value = 'on';
    document.getElementById('pvTau').value = '';
    document.getElementById('pvWarm').value = '';
    document.getElementById('pvMinRows').value = '';
    document.getElementById('pvWinMode').value = 'off';
    document.getElementById('pvWinManualRow').classList.add('hidden');
    activeRecipeId = 'builtin_pih3_dwd';
    state.video.proCustomized = false;
    refreshCompatibilitySelects();
    renderRecipePills();
    syncBeginnerRecipeSelect();
    updateBeginnerSyncBanner();
    drawSig();
    toast('已联动切换至 pi-H3 4步 DWD (FL2VA INT8 + piflow 4步 + 单次直出)');
  } else if (!dwdVal && activeRecipeId === 'builtin_pih3_dwd') {
    activeRecipeId = '';
    if (!expertOverride) {
      document.getElementById('pvSampler').value = 'auto';
      document.getElementById('pvSteps').value = 0;
      document.getElementById('pvWinMode').value = 'auto';
    }
    renderRecipePills();
    syncBeginnerRecipeSelect();
    updateBeginnerSyncBanner();
  }
  schedulePreview();
}

function markProCustom() {
  if (task === 'video') {
    activeRecipeId = '';
    state.video.proCustomized = true;
    renderRecipePills();
    syncBeginnerRecipeSelect();
    updateBeginnerSyncBanner();
  }
}

function computeSchedulerKnots(preset, steps, shiftStr = '') {
  const name = String(preset || '').trim().toLowerCase();
  if (!['linear', 'simple', 'sgm_uniform', 'karras', 'beta'].includes(name)) return '';
  const n = Math.max(2, Math.min(60, Math.round(Number(steps) > 0 ? Number(steps) : 20)));
  const mShift = String(shiftStr || '').match(/([0-9]+(?:\.[0-9]+)?)/);
  let s = mShift ? parseFloat(mShift[1]) : 3.0;
  if (!Number.isFinite(s) || s <= 0) s = 3.0;
  s = Math.max(0.5, Math.min(20.0, s));

  const vals = [];
  const rho = 7.0, smin = 0.02, smax = 1.0;
  const minInv = Math.pow(smin, 1.0 / rho), maxInv = Math.pow(smax, 1.0 / rho);
  for (let i = 0; i <= n; i++) {
    if (i === 0) { vals.push(1); continue; }
    if (i === n) { vals.push(0); continue; }
    const t = 1.0 - (i / n);
    const r = i / n;
    let raw;
    if (name === 'linear') raw = t;
    else if (name === 'simple') raw = (s * t) / (1.0 + (s - 1.0) * t);
    else if (name === 'sgm_uniform') { const u = Math.pow(t, 0.75); raw = (s * u) / (1.0 + (s - 1.0) * u); }
    else if (name === 'karras') { const ks = Math.pow(maxInv + r * (minInv - maxInv), rho); raw = (ks - smin) / (smax - smin); }
    else raw = 0.25 * t + 0.75 * (0.5 * (1.0 - Math.cos(Math.PI * t)));
    let v = Math.round(Math.max(0.0001, Math.min(0.9999, raw)) * 10000) / 10000;
    if (vals.length && v >= vals[vals.length - 1]) v = Math.round(Math.max(0.0001, vals[vals.length - 1] - 0.0001) * 10000) / 10000;
    vals.push(v);
  }
  return vals.map(v => String(Number(v.toFixed(4)))).join(',');
}

function onSchedulerPresetChange() {
  const sel = document.getElementById('pvScheduler');
  const kEl = document.getElementById('pvKnots');
  const stEl = document.getElementById('pvSteps');
  if (!sel || !kEl) return;
  const preset = sel.value;
  if (preset === 'custom') {
    try { kEl.focus(); } catch {}
    return;
  }
  if (!preset) {
    kEl.value = '';
    drawSig();
    markProCustom();
    enforceManualFoolproofing();
    schedulePreview();
    return;
  }
  const stepsVal = Number(stEl?.value || 0);
  const effSteps = stepsVal > 0 ? stepsVal : 20;
  if (stepsVal <= 0 && stEl) stEl.value = effSteps;
  const knotsCsv = computeSchedulerKnots(preset, effSteps, document.getElementById('pvShift')?.value || '');
  kEl.value = knotsCsv;
  drawSig();
  markProCustom();
  enforceManualFoolproofing();
  schedulePreview();
}

function onShiftInput() {
  const preset = document.getElementById('pvScheduler')?.value || '';
  if (['linear', 'simple', 'sgm_uniform', 'karras', 'beta'].includes(preset)) {
    const effSteps = Number(document.getElementById('pvSteps')?.value || 0) || 20;
    const kEl = document.getElementById('pvKnots');
    if (kEl) {
      kEl.value = computeSchedulerKnots(preset, effSteps, document.getElementById('pvShift')?.value || '');
      drawSig();
    }
  }
  markProCustom();
  schedulePreview();
}

function onStepsInput() {
  const s = Number(document.getElementById('pvSteps')?.value || 0);
  const schedSel = document.getElementById('pvScheduler');
  const preset = schedSel?.value || '';
  if (['linear', 'simple', 'sgm_uniform', 'karras', 'beta'].includes(preset)) {
    const effSteps = s > 0 ? s : 20;
    const kEl = document.getElementById('pvKnots');
    if (kEl) {
      kEl.value = computeSchedulerKnots(preset, effSteps, document.getElementById('pvShift')?.value || '');
      drawSig();
    }
  } else if (s > 0 && !expertOverride && document.getElementById('pvKnots')?.value.trim()) {
    document.getElementById('pvKnots').value = '';
    if (schedSel) schedSel.value = '';
    drawSig();
  }
  markProCustom();
  schedulePreview();
}

function onKnotsInput() {
  const raw = document.getElementById('pvKnots')?.value.trim() || '';
  const schedSel = document.getElementById('pvScheduler');
  if (schedSel) schedSel.value = raw ? 'custom' : '';
  if (raw) {
    document.getElementById('pvSteps').value = 0;
    if (!expertOverride) {
      const fam = inferLoraFamilyJs(state.video.lora);
      const hasDwd = !!(document.getElementById('pvDwd')?.value);
      if (hasDwd) {
        toast('⚠ pi-H3 4步 DWD 模式不能填手动 Sigmas，请留空走 4 步 piflow');
      } else if (fam === 'lightx2v') {
        toast('⚠ LightX2V 8步 LoRA 填手动 Sigmas 会覆盖 Shift 6/3，建议留空');
      }
    }
  }
  drawSig();
  markProCustom();
  enforceManualFoolproofing();
  schedulePreview();
}

function onCfgInput() {
  const el = document.getElementById('pvCfg');
  if (!el) return;
  let val = Number(el.value || 1.0);
  if (val > 1.0 && !expertOverride) {
    const fam = inferLoraFamilyJs(state.video.lora);
    const hasDwd = !!(document.getElementById('pvDwd')?.value);
    const wm = document.getElementById('pvWinMode')?.value || 'auto';
    if (hasDwd || fam === 'pika' || fam === 'pika_8step' || fam === 'lightx2v' || fam === 'anyflow2') {
      el.value = '1.0';
      val = 1.0;
      toast('⛔ 防呆拦截：蒸馏 LoRA / pi-H3 DWD / AnyFlow2 仅支持 CFG=1.0');
    } else if (wm === 'manual') {
      el.value = '1.0';
      val = 1.0;
      toast('⛔ 防呆拦截：手动分窗与 CFG > 1.0 引擎级互斥，请先关闭分窗再调高 CFG');
    }
  }
  document.getElementById('pvNegWrap').classList.toggle('hidden', val <= 1);
  markProCustom();
  enforceManualFoolproofing();
  schedulePreview();
}

function onSamplerChange() {
  markProCustom();
  enforceManualFoolproofing();
  schedulePreview();
}

function onStepCacheChange() {
  const sc = document.getElementById('pvStepCache')?.value || 'off';
  if (sc !== 'off' && !expertOverride) {
    const fam = inferLoraFamilyJs(state.video.lora);
    const hasDwd = !!(document.getElementById('pvDwd')?.value);
    if (hasDwd || fam === 'pika' || fam === 'pika_8step' || fam === 'lightx2v' || fam === 'anyflow2') {
      document.getElementById('pvStepCache').value = 'off';
      toast('⛔ 防呆拦截：4~8 步蒸馏加速流禁用 TeaCache 跳步，避免残影掉细节');
    }
  }
  markProCustom();
  enforceManualFoolproofing();
  schedulePreview();
}

function setFieldHint(id, msg, level = '') {
  const el = document.getElementById(id);
  if (!el) return;
  if (!msg) {
    el.textContent = '';
    el.className = 'field-hint hidden';
  } else {
    el.textContent = msg;
    el.className = 'field-hint' + (level ? ' ' + level : '');
  }
}

function enforceManualFoolproofing() {
  const fam = inferLoraFamilyJs(state.video.lora);
  const hasDwd = !!(document.getElementById('pvDwd')?.value);
  const cfgVal = Number(document.getElementById('pvCfg')?.value || 1.0);
  const winMode = document.getElementById('pvWinMode')?.value || 'auto';
  const knotsRaw = (document.getElementById('pvKnots')?.value || '').trim();
  const curVidCkpt = document.getElementById('pvCkpt')?.value || 'auto';
  const bakedCkpt = isBakedTurboCkptJs(curVidCkpt);

  // 1. pvSampler: disable illegal samplers when !expertOverride (respecting tela v0.5.3/v0.5.5 gates)
  const sampSel = document.getElementById('pvSampler');
  const caps = appStatus?.env?.doctor?.tela_caps || {};
  const nativeAllowed = ['euler', 'euler_ancestral', 'res_2s', 'res_multistep', 'dpmpp_2m', 'dpmpp_2m_sde', 'er_sde', 'dpmpp_3m_sde', 'unipc'];
  const multistepList = ['res_multistep', 'dpmpp_2m', 'dpmpp_2m_sde', 'er_sde', 'dpmpp_3m_sde', 'unipc'];
  if (sampSel) {
    let sampHint = '';
    for (const opt of sampSel.options) {
      const v = opt.value;
      const verBlocked = (v === 'res_multistep' && caps.res_multistep === false) ||
        (v === 'res_2s' && caps.res_2s === false) ||
        (v === 'unipc' && caps.unipc_sampler === false) ||
        (['euler_ancestral', 'dpmpp_2m', 'dpmpp_2m_sde', 'er_sde', 'dpmpp_3m_sde'].includes(v) && caps.multistep_samplers === false);
      let dis = verBlocked;
      if (!dis && !expertOverride && v !== 'auto') {
        if (hasDwd && v !== 'piflow') dis = true;
        else if (!hasDwd && fam === 'pika' && v !== 'lcm') dis = true;
        else if (!hasDwd && (fam === 'lightx2v' || fam === 'pika_8step' || fam === 'anyflow2') && v !== 'euler') dis = true;
        else if (!hasDwd && fam === 'none' && !nativeAllowed.includes(v) && !bakedCkpt) dis = true;
      }
      opt.disabled = dis;
    }
    // 当前选中项一旦因版本/防呆变为不可用，回落到安全默认 auto，避免把禁用值提交给引擎。
    if (sampSel.selectedOptions[0]?.disabled) sampSel.value = 'auto';
    const curSamp = sampSel.value;
    if (hasDwd) sampHint = 'DWD 锁定 piflow';
    else if (fam === 'pika') sampHint = 'Pika 6步仅配 lcm';
    else if (fam === 'lightx2v') sampHint = 'LightX2V / ref2v_turbo 仅配 euler';
    else if (fam === 'anyflow2') sampHint = 'AnyFlow2 推荐 euler';
    else if (winMode === 'manual' && multistepList.includes(curSamp)) sampHint = '多步求解器分窗需配 --window-blend pin';
    else if (fam === 'none' && bakedCkpt) sampHint = '内置 Turbo/蒸馏底座：可低步数直跑';
    else if (fam === 'none') sampHint = '原生支持 euler / dpmpp / er_sde 等';
    setFieldHint('pvSamplerHint', !expertOverride ? sampHint : '');
  }

  // 2. pvStepCache: disable TeaCache on <=8-step distilled pipelines when !expertOverride
  const scSel = document.getElementById('pvStepCache');
  const isShortDistill = hasDwd || fam === 'pika' || fam === 'pika_8step' || fam === 'lightx2v' || fam === 'anyflow2';
  if (scSel) {
    for (const opt of scSel.options) {
      opt.disabled = !expertOverride && isShortDistill && opt.value !== 'off';
    }
    if (!expertOverride && scSel.selectedOptions[0]?.disabled) scSel.value = 'off';
  }

  // 3. pvWinMode: disable manual windowing when DWD or CFG > 1.0
  const wmSel = document.getElementById('pvWinMode');
  if (wmSel) {
    for (const opt of wmSel.options) {
      opt.disabled = !expertOverride && opt.value === 'manual' && (hasDwd || cfgVal > 1.0);
    }
    if (!expertOverride && wmSel.selectedOptions[0]?.disabled) {
      wmSel.value = 'auto';
      document.getElementById('pvWinManualRow')?.classList.add('hidden');
    }
  }

  // 4. pvCfg inline hint
  if (hasDwd) setFieldHint('pvCfgHint', 'DWD 仅支持 CFG=1.0', 'warn');
  else if (fam === 'pika' || fam === 'lightx2v' || fam === 'pika_8step' || fam === 'anyflow2') setFieldHint('pvCfgHint', '蒸馏 LoRA 锁定 1.0', '');
  else if (winMode === 'manual') setFieldHint('pvCfgHint', '分窗与 CFG>1 互斥', 'warn');
  else setFieldHint('pvCfgHint', '');

  // 5. pvKnots inline hint
  if (hasDwd && knotsRaw) setFieldHint('pvKnotsHint', '⚠ pi-H3 DWD 应留空 Sigmas 走 4 步 piflow', 'err');
  else if (fam === 'lightx2v' && knotsRaw) setFieldHint('pvKnotsHint', '⚠ LightX2V 8步填手动 Sigmas 会吞掉 Shift 6/3', 'err');
  else if (knotsRaw) setFieldHint('pvKnotsHint', '优先级：已填 Sigmas 优先于「步数」框', '');
  else setFieldHint('pvKnotsHint', '');

  // 6. Spark / Warmup high-load hint
  const mpNum = parseFloat(state.video.mp) || 0.98;
  const mpSec = mpNum * (state.video.seconds || 5);
  const spVal = document.getElementById('pvSpark')?.value || 'auto';
  const warmVal = Number(document.getElementById('pvWarm')?.value || 0);
  if (mpSec >= 6.0 && (spVal === 'off' || warmVal >= 0.1)) {
    setFieldHint('pvSparkHint', `⚠ 当前 ${state.video.mp}MP × ${state.video.seconds}s 属于高负载，关闭 Spark 或 warmup=${warmVal} 会让前几步走 Dense 注意力大幅抬高显存与耗时。`, 'warn');
  } else {
    setFieldHint('pvSparkHint', '');
  }

  // 7. Swap psRefTokens vs psWinMode & codec_gazer foolproofing
  const psWm = document.getElementById('psWinMode')?.value || 'auto';
  const psRt = document.getElementById('psRefTokens');
  const noCodecGazer = appStatus?.env?.doctor?.codec_gazer === false;
  if (psRt) {
    for (const opt of psRt.options) {
      let dis = !expertOverride && psWm === 'manual' && opt.value !== 'full';
      if (!expertOverride && noCodecGazer && opt.value === 'codec') dis = true;
      opt.disabled = dis;
    }
    if (!expertOverride && psRt.selectedOptions[0]?.disabled) psRt.value = 'full';
    if (psWm === 'manual') {
      setFieldHint('psRefTokHint', '手动分窗下仅支持 full（引擎互斥）', 'warn');
    } else if (noCodecGazer) {
      setFieldHint('psRefTokHint', 'Windows 版未内置 CodecOPSD 分析器，请用右侧 DnA 参考缓存', '');
    } else if (lastPreviewPlan?.effective?.use_window && task === 'swap' && psRt.value !== 'full') {
      setFieldHint('psRefTokHint', '当前长片已自动滑窗，执行时自动回退 full', 'warn');
    } else {
      setFieldHint('psRefTokHint', '');
    }
  }
}

function applyFieldHighlights(conflicts) {
  const allIds = [
    'pvCkpt','pvDitQuant','pvAttnQuant','pvLora','pvLoraMode','pvDwd','pvVaeDec','pvRefCache',
    'pvSampler','pvSteps','pvKnots','pvShift','pvCfg','pvStepCache','pvSpark','pvSparkReblockReuse','pvWarm','pvWinMode','pvExtra','pVidPrompt','pVidMp','pvSpectral',
    'pvControlnet','pvCtrlMediaBtn','pvLuSeg','pvLatentUpscaler','pvLuMode','pvLuS1','pvLuS2','pvLuSize','pvLuScaleSel','pvLuSplitSigma','pvLuDenoise','pvLuSparkWarmup','pvDialFold','bVidLatentUpscaler',
    'pvResidency','pvOneShot','pvGuidance','pvSlg','pvRefinerResidency','pvMetadataMode',
    'psCkpt','psDitQuant','psAttnQuant','psLora','psRefTokens','psRefCache','psVaeDec','psPins','bSwapPins','psKeyframeUntil','psWinMode','psSparkReblockReuse','psExtra','pSwapMp','psSpectral',
    'psControlnet','psCtrlMediaBtn','psLuSeg','psLatentUpscaler','psLuMode','psLuS1','psLuS2','psLuSize','psLuScaleSel','psLuSplitSigma','psLuDenoise','psLuSparkWarmup','psDialFold','bSwapLatentUpscaler',
    'piCkpt','piLora','piExtra','piDialFold','piSpectral'
  ];
  allIds.forEach(id => {
    const el = document.getElementById(id);
    if (el) { el.classList.remove('field-err', 'field-warn'); }
  });
  const mapIds = (c) => {
    const id = c.id || '';
    const t = [];
    if (id.includes('nvfp4') || id.includes('w4a4') || id.includes('quant_mismatch')) t.push('pvCkpt','pvDitQuant','psCkpt','psDitQuant');
    if (id.includes('attn_fp4') || id.includes('attn_fp8')) t.push('pvAttnQuant','psAttnQuant');
    if (id.includes('vae_dec')) t.push('pvVaeDec','psVaeDec');
    if (id.includes('ref_cache')) t.push('pvRefCache','psRefCache');
    if (id.includes('pins')) t.push('psPins','bSwapPins','psKeyframeUntil');
    if (id.includes('remake') || id.includes('image_ckpt') || id.includes('submode') || id.includes('swap_fl2va')) t.push('pvCkpt','psCkpt');
    if (id.includes('lowbit_lora_fold')) t.push('pvLoraMode');
    if (id.includes('dwd_requires')) t.push('pvDwd','pvCkpt');
    if (id.includes('dwd_with_lora')) t.push('pvDwd','pvLora');
    if (id.includes('dwd_sampling')) t.push('pvDwd','pvSampler','pvSteps','pvKnots');
    if (id.includes('lora_ckpt_role') || id.includes('special_adapter')) t.push('pvLora','psLora');
    if (id.includes('video_lora_on_image')) t.push('piLora');
    if (id.includes('pika_sampling') || id.includes('lightx2v_sampling') || id.includes('anyflow2_sampling') || id.includes('native_too_few')) t.push('pvSampler','pvKnots','pvSteps');
    if (id.includes('native_wrong_sampler') || id.includes('sampler_requires') || id.includes('invalid_sampler')) t.push('pvSampler');
    if (id.includes('multistep_window_blend')) t.push('pvSampler','pvWinBlend','psWinBlend');
    if (id.includes('invalid_knots')) t.push('pvKnots');
    if (id.includes('cfg')) t.push('pvCfg','pvWinMode');
    if (id.includes('teacache')) t.push('pvStepCache');
    if (id.includes('window_dwd') || id.includes('dwd_ignores_prompt')) t.push('pvWinMode','pvDwd');
    if (id.includes('window_without_prompt') || id.includes('window_beat_count') || id.includes('single_pass_with_prompt')) t.push('pvWinMode','pVidPrompt');
    if (id.includes('window_reftokens') || id.includes('codecopsd')) t.push('psRefTokens','psWinMode');
    if (id.includes('small_vram')) t.push('pVidMp','pSwapMp');
    if (id.includes('dense_attn')) t.push('pvSpark','pvWarm');
    if (id.includes('spark_reblock')) t.push('pvSparkReblockReuse','psSparkReblockReuse');
    if (id.includes('spectral')) t.push('pvSpectral','psSpectral','piSpectral');
    if (id === 'latent_upscaler_invalid_steps' || id === 'latent_upscaler_split_steps_mismatch') {
      t.push('pvLuS1','pvLuS2','psLuS1','psLuS2');
    } else if (id === 'latent_upscaler_invalid_size') {
      t.push('pvLuSize','psLuSize');
    } else if (id === 'latent_upscaler_split_denoise_mutex' || id === 'latent_upscaler_upscale_only_dwd_mutex') {
      t.push('pvLuMode','psLuMode');
    } else if (id.includes('latent_upscaler')) {
      t.push('pvLatentUpscaler','psLatentUpscaler','bVidLatentUpscaler','bSwapLatentUpscaler','pvLuSparkWarmup','psLuSparkWarmup');
    }
    if (id === 'refiner_residency_requires_0521' || id === 'refiner_host_low_ram_budget') t.push('pvRefinerResidency');
    else if (id.includes('residency')) t.push('pvResidency');
    if (id.includes('one_shot')) t.push('pvOneShot');
    if (id.includes('metadata_mode')) t.push('pvMetadataMode');
    if (id.includes('guidance')) t.push('pvGuidance','pvCfg','pvWinMode');
    if (id.includes('slg')) t.push('pvSlg','pvWinMode','pvControlnet');
    if (id.includes('controlnet')) t.push('pvControlnet','pvCtrlMediaBtn','psControlnet','psCtrlMediaBtn');
    if (id.includes('dial_')) t.push('pvDialFold','psDialFold','piDialFold');
    if (id.includes('forced_single_pass')) t.push('pvWinMode','psWinMode');
    if (id.includes('extra_')) t.push('pvExtra','psExtra','piExtra');
    return t;
  };
  for (const c of (conflicts || [])) {
    const cls = c.severity === 'error' ? 'field-err' : (c.severity === 'warn' ? 'field-warn' : '');
    if (!cls) continue;
    for (const fid of mapIds(c)) {
      const el = document.getElementById(fid);
      if (!el) continue;
      if (cls === 'field-err') { el.classList.remove('field-warn'); el.classList.add('field-err'); }
      else if (!el.classList.contains('field-err')) el.classList.add('field-warn');
    }
  }
}

function snapWindowInputs(prefix) {
  const fEl = document.getElementById(prefix + 'WinF');
  const oEl = document.getElementById(prefix + 'WinO');
  if (!fEl || !oEl) return;
  const wf = Math.max(4, Math.round(((Number(fEl.value) || 141) - 5) / 17)) * 17 + 5;
  const maxJ = Math.max(1, Math.floor((wf - 5) / 17) - 1);
  const wo = Math.max(1, Math.min(maxJ, Math.round(((Number(oEl.value) || 39) - 5) / 17))) * 17 + 5;
  if (Number(fEl.value) !== wf || Number(oEl.value) !== wo) {
    fEl.value = wf;
    oEl.value = wo;
    toast(`滑窗已对齐 MiniMax-H3 17k+5 相位网格：${wf} 帧 / 重叠 ${wo} 帧`);
  }
  schedulePreview();
}

function toggleExpertOverride(on, opts = {}) {
  expertOverride = !!on;
  const pill = document.getElementById('pvExpertPill');
  const lbl = document.getElementById('pvExpertLbl');
  const chk = document.getElementById('pvExpertOverride');
  if (chk) chk.checked = expertOverride;
  if (pill) pill.classList?.toggle('on', expertOverride);
  if (lbl) lbl.textContent = expertOverride ? '🔓 自由实验模式' : '防呆联动中';
  if (!opts.skipSave && typeof fetch === 'function') {
    apiJson('/api/settings', {
      method: 'POST',
      body: JSON.stringify({ expert_override_default: expertOverride }),
    }).catch(() => {});
  }
  refreshCompatibilitySelects();
  enforceManualFoolproofing();
  schedulePreview(true);
}

function onVidDurPreset(prefix, val) {
  const isCust = val === 'custom';
  document.getElementById('bVidDurPreset').value = val;
  document.getElementById('pVidDurPreset').value = val;
  document.getElementById('bVidCustomSecWrap').classList.toggle('hidden', !isCust);
  document.getElementById('pVidCustomSecRow').classList.toggle('hidden', !isCust);
  if (!isCust) {
    state.video.durCustomMode = false;
    syncVidField('seconds', parseFloat(val));
  } else {
    state.video.durCustomMode = true;
    const input = document.getElementById(prefix === 'b' ? 'bVidCustomSec' : 'pVidCustomSec');
    if (input && document.activeElement !== input) input.value = state.video.seconds;
    syncVidField('seconds', state.video.seconds, { keepCustom: true });
    if (input) { try { input.focus(); input.select(); } catch {} }
  }
}

function syncExtendAnchor(val) {
  const a = ['head', 'tail'].includes(String(val)) ? String(val) : 'auto';
  state.video.extendAnchor = a;
  ['bVidExtAnchor', 'pVidExtAnchor'].forEach(id => { const el = document.getElementById(id); if (el) el.value = a; });
  updateCli();
}

function syncExtendPrefixNoise(val) {
  let n = Number(val);
  if (!Number.isFinite(n) || n < 0) n = 0;
  if (n > 0.5) n = 0.5;
  n = Math.round(n * 10000) / 10000;
  state.video.extendPrefixNoise = n;
  ['bVidExtPrefixNoise', 'pVidExtPrefixNoise', 'pvPrefixNoise'].forEach(id => {
    const el = document.getElementById(id);
    if (el && document.activeElement !== el) el.value = n > 0 ? String(n) : '';
  });
  updateCli();
}

function syncVidField(field, val, opts = {}) {
  if (field === 'prompt') {
    state.video.prompt = val; document.getElementById('bVidPrompt').value = val; document.getElementById('pVidPrompt').value = val;
    if (typeof updateDialogueUi === 'function') updateDialogueUi();
  }
  if (field === 'audio') {
    state.video.audioMode = val;
    if (typeof updateDialogueUi === 'function') updateDialogueUi();
  }
  if (field === 'aspect') { state.video.aspect = val; document.getElementById('bVidAspect').value = val; document.getElementById('pVidAspect').value = val; }
  if (field === 'mp') { state.video.mp = val; document.getElementById('bVidMp').value = val; document.getElementById('pVidMp').value = val; }
  if (field === 'seconds') {
    const parsed = parseFloat(val);
    // Partial/empty typing: keep the last valid seconds instead of hiding the custom box.
    if (!Number.isNaN(parsed) && parsed > 0) {
      state.video.seconds = Math.round(Math.max(0.5, Math.min(600, parsed)) * 100) / 100;
    }
    const keepCustom = opts.keepCustom === true || (opts.keepCustom !== false && state.video.durCustomMode);
    const bIn = document.getElementById('bVidCustomSec');
    const pIn = document.getElementById('pVidCustomSec');
    if (bIn && document.activeElement !== bIn) bIn.value = state.video.seconds;
    if (pIn && document.activeElement !== pIn) pIn.value = state.video.seconds;
    const presetKey = String(state.video.seconds);
    const isPreset = ['2.5', '3', '5', '10', '15', '20', '30', '45', '60', '90', '120'].includes(presetKey);
    const bPre = document.getElementById('bVidDurPreset');
    const pPre = document.getElementById('pVidDurPreset');
    if (keepCustom) {
      // Custom mode stays sticky: equal-to-preset values must NOT snap the selects
      // back or hide the focused custom input mid-typing.
      state.video.durCustomMode = true;
      if (bPre && bPre.value !== 'custom') bPre.value = 'custom';
      if (pPre && pPre.value !== 'custom') pPre.value = 'custom';
      document.getElementById('bVidCustomSecWrap')?.classList.remove('hidden');
      document.getElementById('pVidCustomSecRow')?.classList.remove('hidden');
    } else {
      const targetPre = isPreset ? presetKey : 'custom';
      if (bPre && bPre.value !== targetPre) bPre.value = targetPre;
      if (pPre && pPre.value !== targetPre) pPre.value = targetPre;
      document.getElementById('bVidCustomSecWrap')?.classList.toggle('hidden', isPreset);
      document.getElementById('pVidCustomSecRow')?.classList.toggle('hidden', isPreset);
      if (!isPreset) state.video.durCustomMode = true;
    }
  }
  if (field === 'audio') {
    state.video.audioMode = val;
    const bAud = document.getElementById('bVidAudio');
    if (bAud) {
      let cOpt = bAud.querySelector('option[value="custom_file"]');
      if (val === 'custom_file') {
        if (!cOpt) {
          cOpt = document.createElement('option');
          cOpt.value = 'custom_file';
          cOpt.textContent = '外部音轨驱动 (专业版)';
          bAud.appendChild(cOpt);
        }
        bAud.value = 'custom_file';
      } else {
        if (cOpt) cOpt.remove();
        bAud.value = val;
      }
    }
    const pAud = document.getElementById('pVidAudio');
    if (pAud) pAud.value = val;
    document.getElementById('pvAudioFileWrap')?.classList.toggle('hidden', val !== 'custom_file');
  }
  if (field === 'lora') {
    state.video.lora = val;
    const bEl = document.getElementById('bVidLora');
    const pEl = document.getElementById('pvLora');
    if (bEl) bEl.value = val;
    if (pEl) pEl.value = val;
    document.getElementById('bVidLoraStr').classList.toggle('hidden', val === 'none');
    if (!opts.skipAlign) alignSamplingForLora(val, !!opts.silent);
  }
  if (field === 'loraStr') { state.video.loraStr = numOr(val, 1.0); document.getElementById('bVidLoraStr').value = val; document.getElementById('pvLoraStr').value = val; }

  const sz = getActiveCanvasSize('video');
  const f = secToFrames(state.video.seconds);
  const realSec = (f / 24).toFixed(2);
  document.getElementById('bVidSizePill').textContent = `${sz} · ${f}f (${realSec}s)`;
  const bSnap = document.getElementById('bVidCustomSnapLbl');
  if (bSnap) bSnap.textContent = `→ ${f}f (${realSec}s)`;
  document.getElementById('pvGeoInfo').textContent = `${sz} · ${state.video.aspect === 'custom' ? '自定义' : state.video.mp + 'MP'} · ${f} 帧 (${realSec}s)`;
  document.getElementById('pVidCustomFramesLbl').textContent = `目标 ${state.video.seconds}s → 贴合最近 17k+5 网格：${f} 帧 (实际 ${realSec}s)`;
  _refreshCustomSizeUi('video');
  _refreshChainedUpscaleUi('video');
  schedulePreview();
}

function syncImgField(field, val) {
  if (field === 'prompt') { state.image.prompt = val; document.getElementById('bImgPrompt').value = val; document.getElementById('pImgPrompt').value = val; }
  if (field === 'aspect') { state.image.aspect = val; document.getElementById('bImgAspect').value = val; document.getElementById('pImgAspect').value = val; }
  if (field === 'mp') { state.image.mp = val; document.getElementById('bImgMp').value = val; document.getElementById('pImgMp').value = val; }
  if (field === 'lora') {
    state.image.lora = val;
    document.getElementById('bImgLora').value = val;
    document.getElementById('piLora').value = val;
    document.getElementById('bImgLoraStr').classList.toggle('hidden', val === 'none');
  }
  if (field === 'loraStr') { state.image.loraStr = numOr(val, 0.8); document.getElementById('bImgLoraStr').value = val; document.getElementById('piLoraStr').value = val; }
  if (field === 'colorMatch') {
    const cm = val === 'reinhard' ? 'reinhard' : 'off';
    state.image.colorMatch = cm;
    const bCm = document.getElementById('bImgColorMatch');
    const pCm = document.getElementById('piColorMatch');
    if (bCm && bCm.value !== cm) bCm.value = cm;
    if (pCm && pCm.value !== cm) pCm.value = cm;
  }

  const sz = getActiveCanvasSize('image');
  const isSrcSize = state.image.aspect === 'source' || state.image.mp === 'source';
  const imgAspLbl = state.image.aspect === 'custom' ? '自定义' : (state.image.aspect === 'source' ? '跟随参考图比例' : state.image.aspect);
  const imgMpLbl = state.image.mp === 'source' ? '跟随参考图像素' : String(state.image.mp || '4mp').toUpperCase();
  document.getElementById('bImgSizePill').textContent = isSrcSize ? '跟随参考图' : sz;
  document.getElementById('pImgSizePill').textContent = isSrcSize ? `${imgAspLbl} · ${imgMpLbl}` : `${imgAspLbl} · ${imgMpLbl} (${sz})`;
  _refreshCustomSizeUi('image');
  _refreshChainedUpscaleUi('image');
  schedulePreview();
}

function _calcPipelineSizeInfo(kind) {
  const st = state[kind] || {};
  const baseSize = getActiveCanvasSize(kind);
  const lu = String(st.latentUpscaler || 'off').trim();
  const luLow = lu.toLowerCase();
  const luEnabled = (kind === 'video' || kind === 'swap') && !!lu && luLow !== 'off' && luLow !== 'none';
  const luSz = String(st.latentUpscalerSize || '').trim();
  const luScale = luEnabled ? (Number(st.latentUpscalerScale) || 2) : 1;
  let stage2Size = baseSize;
  if (luEnabled) {
    if (/^\d+x\d+$/i.test(luSz)) {
      stage2Size = luSz.toLowerCase();
    } else {
      const m = String(baseSize).match(/^(\d+)x(\d+)$/i);
      if (m) stage2Size = `${Math.round(Number(m[1]) * luScale)}x${Math.round(Number(m[2]) * luScale)}`;
    }
  }
  const luLabel = luLow.includes('lms') ? 'LMS v0.1' : (luLow === '3d_conv_v1' || luLow.includes('3d_conv') ? '3D-Conv v1' : '潜空间二采');

  const up = String(st.upscaler || 'off').trim();
  const upLow = up.toLowerCase();
  const upEnabled = !!up && upLow !== 'off' && upLow !== 'none';
  const isRelay = !upLow.includes('seedvr2');
  const isRelayX4 = isRelay && (upLow.includes('relayvsr-x4') || upLow.includes('relayvsr_x4'));
  const upScale = upEnabled ? (isRelay ? (isRelayX4 ? 4 : 2) : (Number(st.upscalerScale) || 2)) : 1;
  let finalSize = stage2Size;
  const m2 = String(stage2Size).match(/^(\d+)x(\d+)$/i);
  if (upEnabled && m2) {
    finalSize = `${Math.round(Number(m2[1]) * upScale)}x${Math.round(Number(m2[2]) * upScale)}`;
  }
  const upLabel = upLow.includes('seedvr2-7b') ? 'SeedVR2 7B' : (upLow.includes('seedvr2') ? 'SeedVR2 3B' : 'RelayVSR');
  return {
    baseSize,
    luEnabled,
    luLabel,
    luScale,
    stage2Size,
    upEnabled,
    upLabel,
    upScale,
    isRelay,
    finalSize,
    chainedBoth: luEnabled && upEnabled,
  };
}

function _calcUpscaledSizeLabel(kind) {
  const p = _calcPipelineSizeInfo(kind);
  if (p.upEnabled) {
    return { enabled: true, mode: 'pixel', baseSize: p.baseSize, outSize: p.finalSize, scale: p.upScale, isRelay: p.isRelay, engLabel: p.upLabel };
  }
  if (p.luEnabled) {
    return { enabled: true, mode: 'latent', baseSize: p.baseSize, outSize: p.stage2Size, scale: p.luScale, isRelay: false, engLabel: p.luLabel };
  }
  return { enabled: false, mode: 'off', baseSize: p.baseSize, outSize: p.baseSize, scale: 2, isRelay: true, engLabel: 'RelayVSR' };
}

function _resolveBoundLatentUpscaler(selVal) {
  const raw = String(selVal || 'off').trim();
  const low = raw.toLowerCase();
  if (!raw || low === 'off' || low === 'none') return null;
  const lus = appStatus?.models?.available_latent_upscalers || [];
  let hit = lus.find(u => {
    const fn = String(u.filename || '').toLowerCase();
    const bn = fn.split('/').pop();
    return low === fn || low === bn;
  });
  if (!hit && (low === 'lms_v01' || low === 'lms-v01' || low === 'lms')) {
    hit = lus.find(u => String(u.variant || '').toLowerCase() === 'lms_v01' || String(u.filename || '').toLowerCase().includes('lms'));
  } else if (!hit && (low === '3d_conv_v1' || low === '3dconv_v1' || low === '3d-conv-v1')) {
    hit = lus.find(u => String(u.variant || '').toLowerCase() === '3d_conv_v1' || !String(u.filename || '').toLowerCase().includes('lms'));
  } else if (!hit && (low === 'auto' || low === 'default' || low === '3dconv' || low === '3d-conv')) {
    hit = lus[0] || null;
  }
  return hit || null;
}

function _refreshChainedUpscaleUi(kind) {
  const st = state[kind];
  if (!st) return;
  const cfgMap = {
    swap: { bLuRes: 'bSwapLuRes', bLuBindHint: 'bSwapLuBindHint', bRes: 'bSwapUpRes', luSeg: 'psLuSeg', luBadge: 'psLuResBadge', luBindHint: 'psLuBindHint', luBody: 'psLuBody', toggle: 'psUpToggle', seg: 'psUpModeSeg', badge: 'psUpResBadge', chainBanner: 'psChainBanner', body: 'psUpBody', scale: 'psUpScale', relay: 'psUpRelayOpts', seed: 'psUpSeedOpts' },
    video: { bLuRes: 'bVidLuRes', bLuBindHint: 'bVidLuBindHint', bRes: 'bVidUpRes', luSeg: 'pvLuSeg', luBadge: 'pvLuResBadge', luBindHint: 'pvLuBindHint', luBody: 'pvLuBody', toggle: 'pvUpToggle', seg: 'pvUpModeSeg', badge: 'pvUpResBadge', chainBanner: 'pvChainBanner', body: 'pvUpBody', scale: 'pvUpScale', relay: 'pvUpRelayOpts', seed: 'pvUpSeedOpts' },
    image: { bLuRes: '', bLuBindHint: '', bRes: 'bImgUpRes', luSeg: '', luBadge: '', luBindHint: '', luBody: '', toggle: 'piUpToggle', seg: '', badge: 'piUpResBadge', chainBanner: '', body: 'piUpBody', scale: 'piUpScale', relay: 'piUpRelayOpts', seed: 'piUpSeedOpts' }
  }[kind];
  if (!cfgMap) return;
  const pipe = _calcPipelineSizeInfo(kind);

  // Latent Upscaler (Stage 2) controls & badges
  if (cfgMap.luSeg) {
    const luSegEl = document.getElementById(cfgMap.luSeg);
    if (luSegEl && luSegEl.children) {
      for (const btn of luSegEl.children) {
        btn?.classList?.toggle('active', btn?.dataset?.val === (pipe.luEnabled ? 'on' : 'off'));
      }
    }
    document.getElementById(cfgMap.luBody)?.classList?.toggle('hidden', !pipe.luEnabled);
    const luTxt = pipe.luEnabled ? `${pipe.luLabel} ${pipe.luScale}× → ${pipe.stage2Size}` : `直出 ${pipe.baseSize}`;
    [cfgMap.bLuRes, cfgMap.luBadge].forEach(id => {
      if (!id) return;
      const el = document.getElementById(id);
      if (el) {
        el.textContent = luTxt;
        el.className = `badge mono ${pipe.luEnabled ? 'b-green' : 'b-blue'}`;
      }
    });
    const hit = pipe.luEnabled ? _resolveBoundLatentUpscaler(st.latentUpscaler) : null;
    const bindHtml = !pipe.luEnabled
      ? ''
      : (hit
        ? `已绑定本地权重：<span class="mono" data-i18n-skip>${esc(hit.filename)} (${esc(String(hit.size_gb ?? '?'))}G · ${esc(String(hit.precision || '').toUpperCase())})</span>`
        : '未检测到本地权重，请点击「模型库」下载（Tela 仅支持 .safetensors，不支持 .pth）');
    const proBindEl = cfgMap.luBindHint ? document.getElementById(cfgMap.luBindHint) : null;
    if (proBindEl) {
      proBindEl.innerHTML = bindHtml;
      if (proBindEl.style) proBindEl.style.color = hit ? 'var(--green)' : 'var(--amber)';
    }
    const begBindEl = cfgMap.bLuBindHint ? document.getElementById(cfgMap.bLuBindHint) : null;
    if (begBindEl) {
      begBindEl.classList?.toggle('hidden', !pipe.luEnabled);
      begBindEl.innerHTML = bindHtml;
      if (begBindEl.style) begBindEl.style.color = hit ? 'var(--green)' : 'var(--amber)';
    }
  }

  // Pixel Upscaler (Stage 3) controls & badges
  const tEl = document.getElementById(cfgMap.toggle);
  if (tEl) tEl.checked = pipe.upEnabled;
  const segEl = cfgMap.seg ? document.getElementById(cfgMap.seg) : null;
  if (segEl && segEl.children) {
    for (const btn of segEl.children) {
      btn?.classList?.toggle('active', btn?.dataset?.val === (pipe.upEnabled ? 'pixel' : 'off'));
    }
  }
  const bBody = document.getElementById(cfgMap.body);
  if (bBody) bBody.classList.toggle('hidden', !pipe.upEnabled);
  if (cfgMap.chainBanner) {
    document.getElementById(cfgMap.chainBanner)?.classList?.toggle('hidden', !pipe.chainedBoth);
  }
  const upTxt = pipe.upEnabled
    ? (pipe.chainedBoth ? `${pipe.baseSize} → ${pipe.stage2Size} → ${pipe.finalSize}` : `${pipe.upLabel} ${pipe.upScale}× → ${pipe.finalSize}`)
    : `直出 ${pipe.stage2Size}`;
  [cfgMap.bRes, cfgMap.badge].forEach(id => {
    if (!id) return;
    const el = document.getElementById(id);
    if (el) {
      el.textContent = upTxt;
      el.className = `badge mono ${pipe.upEnabled ? 'b-green' : 'b-blue'}`;
    }
  });
  const rEl = document.getElementById(cfgMap.relay);
  const sdEl = document.getElementById(cfgMap.seed);
  if (rEl) rEl.classList.toggle('hidden', !pipe.isRelay);
  if (sdEl) sdEl.classList.toggle('hidden', pipe.isRelay);
  const sEl = document.getElementById(cfgMap.scale);
  if (sEl && pipe.upEnabled && pipe.isRelay) {
    st.upscalerScale = pipe.upScale;
    sEl.value = String(pipe.upScale);
    sEl.disabled = true;
  } else if (sEl) {
    sEl.disabled = false;
  }
  updateStepSummaries();
}

function setLatentUpscaleEnabled(kind, enabled) {
  const st = state[kind];
  if (!st) return;
  if (enabled) {
    let nextLu = (st.latentUpscaler && st.latentUpscaler !== 'off') ? st.latentUpscaler : st.lastLatentUpscaler;
    if (!nextLu || nextLu === 'off') {
      const lus = appStatus?.models?.available_latent_upscalers || [];
      const has3d = lus.some(u => u.variant === '3d_conv_v1' || !String(u.filename || '').toLowerCase().includes('lms'));
      const hasLms = lus.some(u => u.variant === 'lms_v01' || String(u.filename || '').toLowerCase().includes('lms'));
      nextLu = has3d ? '3d_conv_v1' : (hasLms ? 'lms_v01' : (lus[0]?.filename || '3d_conv_v1'));
    }
    syncLatentUpscale(kind, 'latentUpscaler', nextLu);
  } else {
    syncLatentUpscale(kind, 'latentUpscaler', 'off');
  }
}

function setChainedUpscaleMode(kind, mode) {
  const st = state[kind];
  if (!st) return;
  if (mode === 'latent') {
    setLatentUpscaleEnabled(kind, true);
    return;
  }
  if (mode === 'pixel') {
    const next = (st.upscaler && st.upscaler !== 'off') ? st.upscaler : (st.lastUpscaler || 'relayvsr');
    syncChainedUpscale(kind, 'upscaler', next);
  } else {
    syncChainedUpscale(kind, 'upscaler', 'off');
  }
}

function syncLatentUpscale(kind, field, val) {
  const st = state[kind];
  if (!st) return;
  const px = kind === 'video' ? 'pv' : 'ps';
  if (field === 'latentUpscaler') {
    const v = String(val || 'off');
    st.latentUpscaler = v;
    if (v !== 'off') {
      st.lastLatentUpscaler = v;
    }
    const sel = document.getElementById(px + 'LatentUpscaler');
    if (sel && document.activeElement !== sel) sel.value = v;
    const bEl = document.getElementById(kind === 'video' ? 'bVidLatentUpscaler' : 'bSwapLatentUpscaler');
    if (bEl && document.activeElement !== bEl) {
      const bVal = (v === 'auto') ? '3d_conv_v1' : v;
      if ([...(bEl.options || [])].some(o => o.value === bVal)) bEl.value = bVal;
    }
  } else if (field === 'mode') {
    st.latentUpscalerMode = String(val || 'split');
  } else if (field === 's1') {
    const s = String(val ?? '').trim();
    st.latentUpscalerS1 = s ? Math.max(0, Math.round(numOr(s, 0))) : 0;
  } else if (field === 's2') {
    const s = String(val ?? '').trim();
    st.latentUpscalerS2 = s ? Math.max(0, Math.round(numOr(s, 0))) : 0;
  } else if (field === 'splitSigma') {
    const s = String(val || '').trim();
    st.latentUpscalerSplitSigma = s;
    const ssEl = document.getElementById(px + 'LuSplitSigma');
    if (ssEl && document.activeElement !== ssEl) ssEl.value = s;
  } else if (field === 'denoise') {
    const d = Math.max(0.05, Math.min(1.0, numOr(val, 0.45)));
    st.latentUpscalerDenoise = d;
    const dnEl = document.getElementById(px + 'LuDenoise');
    if (dnEl && document.activeElement !== dnEl) dnEl.value = String(d);
  } else if (field === 'scaleSel') {
    if (val === 'custom') {
      if (!st.latentUpscalerSize) st.latentUpscalerSize = getActiveCanvasSize(kind) || '1920x1088';
      const szEl = document.getElementById(px + 'LuSize');
      if (szEl) szEl.value = st.latentUpscalerSize;
    } else {
      st.latentUpscalerSize = '';
      st.latentUpscalerScale = Number(val) || 2;
    }
  } else if (field === 'size') {
    const s = String(val || '').trim();
    st.latentUpscalerSize = s;
    const szEl2 = document.getElementById(px + 'LuSize');
    if (szEl2 && document.activeElement !== szEl2) szEl2.value = s;
  } else if (field === 'sparkWarmup') {
    const s = String(val ?? '').trim();
    st.latentUpscalerSparkWarmup = s;
    const swEl = document.getElementById(px + 'LuSparkWarmup');
    if (swEl && document.activeElement !== swEl) swEl.value = s;
  }
  const lm = st.latentUpscalerMode || 'split';
  document.getElementById(px + 'LuSplitRow')?.classList?.toggle('hidden', lm !== 'split');
  document.getElementById(px + 'LuRefineRow')?.classList?.toggle('hidden', lm !== 'refine');
  document.getElementById(px + 'LuSparkRow')?.classList?.toggle('hidden', lm === 'upscale_only');
  const scaleSelEl = document.getElementById(px + 'LuScaleSel');
  document.getElementById(px + 'LuSizeRow')?.classList?.toggle('hidden', scaleSelEl?.value !== 'custom' && !st.latentUpscalerSize);
  _refreshChainedUpscaleUi(kind);
  schedulePreview();
}

function syncControlField(kind, field, val) {
  const st = state[kind];
  if (!st) return;
  if (field === 'controlnet') st.controlnet = String(val || 'off');
  else if (field === 'strength') st.controlStrength = Math.max(0.1, Math.min(2.0, numOr(val, 1.0)));
  else if (field === 'start') st.controlStart = Math.max(0, Math.min(1, numOr(val, 0)));
  else if (field === 'end') st.controlEnd = Math.max(0, Math.min(1, numOr(val, 1)));
  renderControlUi(kind);
  schedulePreview();
}

function clearControlMedia(kind) {
  const st = state[kind];
  if (!st) return;
  st.controlMedia = '';
  st.controlName = '';
  renderControlUi(kind);
  schedulePreview();
}

function renderControlUi(kind) {
  const st = state[kind];
  if (!st) return;
  const px = kind === 'video' ? 'pv' : 'ps';
  const sel = document.getElementById(px + 'Controlnet');
  if (sel && document.activeElement !== sel && [...(sel.options || [])].some(o => o.value === (st.controlnet || 'off'))) {
    sel.value = st.controlnet || 'off';
  }
  const on = (st.controlnet && st.controlnet !== 'off') || !!st.controlMedia;
  document.getElementById(px + 'CnOpts')?.classList?.toggle('hidden', !on);
  const btn = document.getElementById(px + 'CtrlMediaBtn');
  if (btn) btn.textContent = st.controlName || '选择引导视频或图片';
  document.getElementById(px + 'CtrlClrBtn')?.classList?.toggle('hidden', !st.controlMedia);
  const badge = document.getElementById(px + 'CnBadge');
  if (badge) {
    badge.textContent = on ? `${st.controlStrength ?? 1.0}` : '关闭';
  }
}

function addDialItem(kind, item = null) {
  if (!state[kind]) return;
  if (!Array.isArray(state[kind].dials)) state[kind].dials = [];
  const avail = appStatus?.models?.available_dials || [];
  state[kind].dials.push({
    file: String(item?.file || avail[0]?.filename || ''),
    strength: item?.strength != null ? numOr(item.strength, 1.0) : 1.0,
    hold: !!item?.hold
  });
  renderDialList(kind);
  schedulePreview();
}

function updateDialItem(kind, idx, field, val) {
  const list = state[kind]?.dials || [];
  if (!list[idx]) return;
  if (field === 'file') list[idx].file = String(val || '');
  else if (field === 'strength') list[idx].strength = Math.max(-5, Math.min(5, numOr(val, 1.0)));
  else if (field === 'hold') list[idx].hold = !!val;
  renderDialList(kind);
  schedulePreview();
}

function removeDialItem(kind, idx) {
  if (!state[kind]?.dials) return;
  state[kind].dials.splice(idx, 1);
  renderDialList(kind);
  schedulePreview();
}

function _serializeDials(kind) {
  return (state[kind]?.dials || [])
    .filter(d => d && String(d.file || '').trim())
    .map(d => ({
      file: String(d.file).trim(),
      strength: Number.isFinite(Number(d.strength)) ? Number(d.strength) : 1.0,
      hold: !!d.hold
    }));
}

function renderDialList(kind) {
  const px = kind === 'video' ? 'pv' : (kind === 'swap' ? 'ps' : 'pi');
  const box = document.getElementById(px + 'DialsList');
  const cntEl = document.getElementById(px + 'DialCnt');
  const list = state[kind]?.dials || [];
  if (cntEl) cntEl.textContent = list.length ? `${list.length} 项` : '关闭';
  if (!box) return;
  const dials = appStatus?.models?.available_dials || [];
  if (!list.length) {
    box.innerHTML = '';
    return;
  }
  box.innerHTML = list.map((item, idx) => {
    const curFile = String(item?.file || '');
    const curKnown = dials.some(d => d.filename === curFile);
    const optsHtml = `<option value="">选择 Dial...</option>`
      + (curFile && !curKnown ? `<option value="${esc(curFile)}" selected data-i18n-skip>${esc(curFile)}</option>` : '')
      + dials.map(d => `<option value="${esc(d.filename)}"${d.filename === curFile ? ' selected' : ''} data-i18n-skip>${esc(d.filename)}</option>`).join('');
    const stVal = item?.strength != null ? item.strength : 1.0;
    return `
      <div style="display:flex;gap:5px;align-items:center;">
        <select style="flex:1;" onchange="updateDialItem('${kind}',${idx},'file',this.value)">${optsHtml}</select>
        <input type="number" class="mono" value="${esc(stVal)}" step="0.1" min="-5" max="5" style="width:58px;" title="Dial 方向强度" oninput="updateDialItem('${kind}',${idx},'strength',this.value)" />
        <label style="display:flex;align-items:center;gap:3px;font-size:11.5px;white-space:nowrap;cursor:pointer;" title="开启 :hold 正交锁定当前特征方向"><input type="checkbox"${item?.hold ? ' checked' : ''} onchange="updateDialItem('${kind}',${idx},'hold',this.checked)" /> <span data-i18n-skip>:hold</span></label>
        <button type="button" class="btn btn-sm" onclick="removeDialItem('${kind}',${idx})" title="移除此 Dial">×</button>
      </div>`;
  }).join('');
}

function syncSparkReblockReuse(kind, val) {
  const st = state[kind];
  if (!st) return;
  st.sparkReblockReuse = (val === 'off') ? 'off' : 'on';
  const el = document.getElementById((kind === 'video' ? 'pv' : 'ps') + 'SparkReblockReuse');
  if (el && document.activeElement !== el) el.value = st.sparkReblockReuse;
  schedulePreview();
}

function _formatRefWithModifiers(it) {
  if (!it || !it.path) return '';
  let out = String(it.path);
  const sz = String(it.sizeMode || '').trim().toLowerCase();
  if (sz === 'match' || sz === 'max') out += ':' + sz;
  if (it.promptOnly) out += ':prompt';
  return out;
}

function setRefItemMod(group, idx, field, val) {
  const arr = group === 'vidMulti' ? state.video.multiItems : (group === 'imgRef' ? state.image.refs : state.swap.extraRefs);
  if (!arr || !arr[idx]) return;
  if (field === 'sizeMode') arr[idx].sizeMode = String(val || '');
  if (group === 'vidMulti') renderVidMultiList();
  else if (group === 'imgRef') renderImgRefList();
  else renderSwapExtraList();
  schedulePreview();
}

function toggleRefPromptOnly(group, idx) {
  const arr = group === 'vidMulti' ? state.video.multiItems : (group === 'imgRef' ? state.image.refs : state.swap.extraRefs);
  if (!arr || !arr[idx]) return;
  arr[idx].promptOnly = !arr[idx].promptOnly;
  if (group === 'vidMulti') renderVidMultiList();
  else if (group === 'imgRef') renderImgRefList();
  else renderSwapExtraList();
  schedulePreview();
}

function toggleChainedUpscale(kind, enabled) {
  const st = state[kind];
  if (!st) return;
  if (enabled) {
    if (kind === 'video' || kind === 'swap') {
      st.upscaleMode = 'pixel';
    }
    const next = (st.upscaler && st.upscaler !== 'off') ? st.upscaler : (st.lastUpscaler || 'relayvsr');
    syncChainedUpscale(kind, 'upscaler', next);
  } else {
    if ((kind === 'video' || kind === 'swap') && st.upscaleMode === 'pixel') st.upscaleMode = 'off';
    syncChainedUpscale(kind, 'upscaler', 'off');
  }
}

function syncChainedUpscale(kind, field, val) {
  const st = state[kind];
  if (!st) return;
  if (field === 'upscaler') {
    const v = String(val || 'off');
    if (v !== 'off') {
      st.lastUpscaler = v;
      if (kind === 'video' || kind === 'swap') {
        st.upscaleMode = 'pixel';
      }
    } else if ((kind === 'video' || kind === 'swap') && st.upscaleMode === 'pixel') {
      st.upscaleMode = 'off';
    }
    st.upscaler = v;
  } else if (field === 'scale') st.upscalerScale = Number(val) || 2;
  else if (field === 'quant') st.upscalerQuant = String(val || 'int8');
  else if (field === 'detail') {
    st.upscalerDetail = Math.max(0, Math.min(1, numOr(val, 1.0)));
  } else if (field === 'interval') {
    st.upscalerInterval = Math.max(1, Math.min(120, Math.round(numOr(val, 15))));
  } else if (field === 'colorFix') st.upscalerColorFix = String(val || 'lab');
  else if (field === 'tile') st.upscalerTile = Math.max(0, Math.round(Number(val) || 0));

  const mapIds = {
    swap: { upscaler: ['bSwapUpscaler', 'psUpscaler'], scale: ['psUpScale'], quant: ['psUpQuant'], detail: ['psUpDetail'], interval: ['psUpInterval'], colorFix: ['psUpColorFix'], tile: ['psUpTile'] },
    video: { upscaler: ['bVidUpscaler', 'pvUpscaler'], scale: ['pvUpScale'], quant: ['pvUpQuant'], detail: ['pvUpDetail'], interval: ['pvUpInterval'], colorFix: ['pvUpColorFix'], tile: ['pvUpTile'] },
    image: { upscaler: ['bImgUpscaler', 'piUpscaler'], scale: ['piUpScale'], quant: ['piUpQuant'], detail: ['piUpDetail'], colorFix: ['piUpColorFix'], tile: ['piUpTile'] }
  }[kind];
  if (mapIds?.[field]) {
    const vMap = {
      upscaler: st.upscaler,
      scale: String(st.upscalerScale),
      quant: st.upscalerQuant,
      detail: String(st.upscalerDetail),
      interval: String(st.upscalerInterval),
      colorFix: st.upscalerColorFix,
      tile: String(st.upscalerTile)
    };
    mapIds[field].forEach(id => {
      const el = document.getElementById(id);
      if (el && document.activeElement !== el) el.value = vMap[field];
    });
  }
  _refreshChainedUpscaleUi(kind);
  schedulePreview();
}

function syncUpscaleField(field, val) {
  const u = state.upscale;
  if (field === 'upscaler') u.upscaler = String(val || 'relayvsr');
  else if (field === 'scale') u.scale = Number(val) || 2;
  else if (field === 'quant') u.quant = String(val || 'int8');
  else if (field === 'detail') u.detail = Math.max(0, Math.min(1, numOr(val, 1.0)));
  else if (field === 'interval') u.interval = Math.max(1, Math.round(numOr(val, 15)));
  else if (field === 'colorFix') u.colorFix = String(val || 'lab');
  else if (field === 'batchSize') u.batchSize = Math.max(0, Math.round(numOr(val, 0)));
  else if (field === 'overlap') u.overlap = Math.max(0, Math.round(numOr(val, 2)));
  else if (field === 'tile') u.tile = Math.max(0, Math.round(numOr(val, 0)));
  else if (field === 'tileOverlap') u.tileOverlap = Math.max(0, Math.round(numOr(val, 64)));
  else if (field === 'noise') u.noise = Math.max(0, Math.min(2, numOr(val, 1.0)));

  const upLow = String(u.upscaler || '').toLowerCase();
  const isRelay = !upLow.includes('seedvr2');
  const isRelayX4 = isRelay && (upLow.includes('relayvsr-x4') || upLow.includes('relayvsr_x4'));
  if (isRelay) u.scale = isRelayX4 ? 4 : 2;
  [['bUpEngine', 'puEngine', u.upscaler], ['bUpScale', 'puScale', String(u.scale)], ['bUpQuant', 'puQuant', u.quant]].forEach(([a, b, v]) => {
    const ea = document.getElementById(a), eb = document.getElementById(b);
    if (ea) ea.value = v;
    if (eb) eb.value = v;
  });
  ['bUpScale', 'puScale'].forEach(id => { const el = document.getElementById(id); if (el) el.disabled = isRelay; });
  ['bUpDetail', 'puDetail'].forEach(id => { const el = document.getElementById(id); if (el && document.activeElement !== el) el.value = u.detail; });
  ['bUpInterval', 'puInterval'].forEach(id => { const el = document.getElementById(id); if (el && document.activeElement !== el) el.value = u.interval; });
  ['bUpBatch', 'puBatch'].forEach(id => { const el = document.getElementById(id); if (el && document.activeElement !== el) el.value = u.batchSize; });
  ['bUpOverlap', 'puOverlap'].forEach(id => { const el = document.getElementById(id); if (el && document.activeElement !== el) el.value = u.overlap; });
  ['bUpTile', 'puTile'].forEach(id => { const el = document.getElementById(id); if (el && document.activeElement !== el) el.value = u.tile; });
  ['bUpTileOverlap', 'puTileOverlap'].forEach(id => { const el = document.getElementById(id); if (el && document.activeElement !== el) el.value = u.tileOverlap; });
  ['bUpNoise', 'puNoise'].forEach(id => { const el = document.getElementById(id); if (el && document.activeElement !== el) el.value = u.noise; });
  ['bUpColorFix', 'puColorFix'].forEach(id => { const el = document.getElementById(id); if (el) el.value = u.colorFix; });
  document.getElementById('bUpRelayRow')?.classList.toggle('hidden', !isRelay);
  document.getElementById('bUpSeedRow')?.classList.toggle('hidden', isRelay);
  document.getElementById('puRelayOptsRow')?.classList.toggle('hidden', !isRelay);
  document.getElementById('puSeedOptsRow')?.classList.toggle('hidden', isRelay);
  schedulePreview();
}

function renderUpscaleDrops() {
  const u = state.upscale;
  const isVid = u.inputMediaType === 'video' || /\.(mp4|mov|mkv|webm|avi)$/i.test(u.inputName || '');
  const metaTxt = (u.inputMeta?.width && u.inputMeta?.height) ? `${u.inputMeta.width}×${u.inputMeta.height}` : '';
  const html = u.inputUrl
    ? `${isVid ? `<video class="drop-thumb" src="${esc(u.inputUrl)}" muted></video>` : `<img class="drop-thumb" ${thumbAttrs(u.inputUrl, u.inputName)} />`}<span class="drop-replace" onclick="event.stopPropagation();pickFile('upscaleInput')">更换</span>${metaTxt ? `<span class="drop-meta-pill">${metaTxt}</span>` : ''}<div style="display:flex;align-items:center;gap:6px;width:100%;justify-content:space-between;"><span style="font-size:12px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(u.inputName)}</span><button type="button" class="btn btn-sm" onclick="event.stopPropagation();clearUpscaleInput()">清除</button></div>`
    : `<div style="font-size:13px;font-weight:600;">拖入 MP4 / MOV 视频或 PNG / JPG 图片</div><div class="sub">原生 RelayVSR / SeedVR2（自动保留原片 FPS 与音轨）</div>`;
  ['bUpDrop', 'pUpDrop'].forEach(id => {
    const el = document.getElementById(id);
    if (el) { el.innerHTML = html; el.classList.toggle('filled', !!u.inputUrl); }
  });
  updateStepSummaries();
}

function clearUpscaleInput() {
  state.upscale.inputPath = '';
  state.upscale.inputUrl = '';
  state.upscale.inputName = '';
  state.upscale.inputMediaType = '';
  state.upscale.inputMeta = null;
  renderUpscaleDrops();
  schedulePreview();
}

function onWinModeChange(prefix) {
  const m = document.getElementById(prefix + 'WinMode').value;
  document.getElementById(prefix + 'WinManualRow').classList.toggle('hidden', m !== 'manual');
  if (prefix === 'pv' && m !== 'auto') state.video.proCustomized = true;
  enforceManualFoolproofing();
  updateBeginnerSyncBanner();
  schedulePreview();
}

function syncBeginnerRecipeSelect() {
  const sel = document.getElementById('bVidRecipe');
  if (!sel) return;
  const html = `<option value="">自动推荐（省心防爆）</option>` +
    recipes.map(r => `<option value="${esc(r.id)}">${esc(r.builtin ? r.name : I18n.protect(r.name))}${r.builtin ? '' : ' [自定义]'}</option>`).join('');
  sel.innerHTML = html;
  sel.value = activeRecipeId && recipes.some(r => r.id === activeRecipeId) ? activeRecipeId : '';
}

function updateBeginnerSyncBanner() {
  const box = document.getElementById('bProSyncNote');
  const txt = document.getElementById('bProSyncTxt');
  if (!box || !txt) return;
  if (task !== 'video' || mode !== 'beginner') {
    box.classList.add('hidden');
    return;
  }
  const activeR = recipes.find(r => r.id === activeRecipeId);
  if (state.video.proCustomized) {
    txt.textContent = '已继承专业模式的自定义采样参数（新手模式自动保护显存与滑窗安全）';
    box.classList.remove('hidden');
  } else if (activeR) {
    txt.textContent = `当前流派：${activeR.builtin ? activeR.name : I18n.protect(activeR.name)}（与专业模式同步，已开启防爆保护）`;
    box.classList.remove('hidden');
  } else {
    box.classList.add('hidden');
  }
}

function onBeginnerRecipeChange(rid) {
  if (!rid) {
    resetVideoToAuto();
    return;
  }
  applyRecipe(rid, { preserveCanvas: true });
}

function resetVideoToAuto() {
  activeRecipeId = '';
  state.video.proCustomized = false;
  document.getElementById('pvCkpt').value = 'auto';
  document.getElementById('pvDitQuant').value = 'auto';
  document.getElementById('pvAttnQuant').value = 'auto';
  document.getElementById('pvVaeDec').value = 'int8';
  document.getElementById('pvRefCache').value = 'off';
  document.getElementById('pvLoraMode').value = 'auto';
  document.getElementById('pvLora2').value = '';
  state.video.extraLoras = [];
  renderExtraLoras('video');
  document.getElementById('pvDwd').value = '';
  document.getElementById('pvSampler').value = 'auto';
  document.getElementById('pvSteps').value = 0;
  document.getElementById('pvShift').value = '';
  document.getElementById('pvCfg').value = 1.0;
  document.getElementById('pvNegWrap').classList.add('hidden');
  document.getElementById('pvKnots').value = '';
  const schedSelRst = document.getElementById('pvScheduler');
  if (schedSelRst) schedSelRst.value = '';
  document.getElementById('pvSpark').value = 'auto';
  syncSparkReblockReuse('video', 'on');
  document.getElementById('pvTau').value = '';
  document.getElementById('pvWarm').value = '';
  document.getElementById('pvMinRows').value = '';
  document.getElementById('pvStepCache').value = 'off';
  document.getElementById('pvWinMode').value = 'auto';
  document.getElementById('pvWinManualRow').classList.add('hidden');
  document.getElementById('pvExtra').value = '';
  refreshCompatibilitySelects();
  syncVidField('lora', 'auto', { skipAlign: true });
  renderRecipePills();
  syncBeginnerRecipeSelect();
  updateBeginnerSyncBanner();
  drawSig();
  schedulePreview(true);
  toast('已恢复自动推荐配置');
}

function resetBeginnerAuto() {
  resetVideoToAuto();
}

/* ================= REAL-HARDWARE OOM & LIVE L0-L6 CONFLICT GUARD ================= */
function refreshOom() {
  schedulePreview();
}

function autoFixOom() {
  const vp = lastPreviewPlan?.vram_plan;
  if (vp?.commit_tight) {
    openModal('settingsModal');
    toast('可在设置中开启 text=int4 减压');
    return;
  }
  if (task === 'video') {
    if (mode === 'pro' && document.getElementById('pvWinMode')?.value === 'off' && !document.getElementById('pvDwd')?.value) {
      document.getElementById('pvWinMode').value = 'auto';
      document.getElementById('pvWinManualRow').classList.add('hidden');
      toast('已切回「自动滑窗」，防止长视频爆显存');
    } else {
      syncVidField('mp', '0.5');
      toast('已调整为 0.5 MP 安全档位');
    }
  } else if (task === 'swap') {
    if (mode === 'pro' && document.getElementById('psWinMode')?.value === 'off') {
      document.getElementById('psWinMode').value = 'auto';
      document.getElementById('psWinManualRow').classList.add('hidden');
      toast('换人已切回「自动滑窗」');
    } else {
      syncSwapField('mp', '0.5');
      toast('已调整为 0.5 MP 安全档位');
    }
  } else {
    openModal('settingsModal');
    toast('可在设置中开启 text=int4 减压或调低显存安全线');
  }
  schedulePreview(true);
}

/* ================= FILE UPLOADS ================= */
/* ================= FILE UPLOADS (Bug H: native dialog path + chunked content channel) ================= */
// Keep these constants in sync with Rust upload_spool.rs / ipc.rs; tune after load testing.
// P2-5: inline threshold lowered to 8MiB; larger files go through 8MiB chunks in the Rust spool.
const UPLOAD_INLINE_MAX = 8 * 1024 * 1024;
const UPLOAD_CHUNK_SIZE = 8 * 1024 * 1024;
const UPLOAD_DRAG_HARD_MAX = 2 * 1024 * 1024 * 1024;
const UPLOAD_FILE_CONCURRENCY = 2;
// R5-03: single source of truth for upload extensions (aligned with media.rs).
const MEDIA_IMAGE_EXT_RE = /\.(png|jpe?g|webp|bmp|gif|tiff?|avif)$/i;
const MEDIA_VIDEO_EXT_RE = /\.(mp4|mov|mkv|webm|avi|m4v)$/i;
const MEDIA_AUDIO_EXT_RE = /\.(wav|mp3|m4a|flac|ogg)$/i;
const MIXED_MEDIA_ACCEPT = 'image/*,video/*,.mp4,.mov,.mkv,.webm,.avi,.m4v,.wav,.mp3,.m4a,.flac,.ogg';

function uploadText(key, params = {}) {
  const raw = (typeof I18n !== 'undefined' && typeof I18n.text === 'function') ? I18n.text(key) : key;
  return String(raw).replace(/\{(\w+)\}/g, (_, k) => (k in params ? String(params[k]) : `{${k}}`));
}

function tauriInvoke() {
  return window.__TAURI__?.core?.invoke || window.__TAURI__?.invoke || null;
}

function uploadErrDetail(err) {
  return (err && (err.detail || err.message)) || String(err || '上传失败');
}

function filePathBaseName(p) {
  const s = String(p || '');
  return s.split(/[\\/]/).pop() || 'upload.bin';
}

function uploadAllowMulti(target) {
  return String(target).startsWith('shotRefmod:')
    || ['vidMulti', 'imgRef', 'swapExtra', 'refmodSrc', 'assetRef'].includes(target);
}

function pickFile(target) {
  filePickTarget = target;
  const invoke = tauriInvoke();
  // comfyJson stays on the text path: File.text() is already proven in this WebView.
  if (typeof invoke === 'function' && target !== 'comfyJson') {
    invoke('api_pick_file', { multiple: uploadAllowMulti(target) })
      .then((paths) => {
        const list = Array.isArray(paths) ? paths : [];
        if (!list.length) return;
        const files = list.map(p => ({ path: p, name: filePathBaseName(p), type: '' }));
        return uploadFilesToTarget(target, files);
      })
      .catch(err => toast(uploadErrDetail(err)));
    return;
  }
  const inp = document.getElementById('globalFileInput');
  inp.value = '';
  const isShotRm = String(target).startsWith('shotRefmod:');
  inp.multiple = uploadAllowMulti(target);
  if (target === 'comfyJson') inp.accept = '.json,application/json';
  else if (target === 'vidExtend') inp.accept = 'video/*,.mp4,.mov,.mkv,.webm,.avi,.m4v,.safetensors';
  else if (target === 'swapVid' || target === 'vidCanvas' || target === 'vidDetectCuts' || target === 'vidDub') inp.accept = 'video/*,.mp4,.mov,.mkv,.webm,.avi,.m4v';
  else if (target === 'vidMask') inp.accept = 'image/*,video/*';
  else if (target === 'vidAudio') inp.accept = '.wav,.mp3,.m4a,.flac,.ogg';
  else if (target === 'upscaleInput' || target === 'vidControl' || target === 'swapControl') inp.accept = 'image/*,video/*';
  else if (target === 'assetRef') inp.accept = MIXED_MEDIA_ACCEPT + ',.safetensors';
  else if (target === 'vidMulti' || target === 'refmodSrc' || isShotRm) inp.accept = MIXED_MEDIA_ACCEPT;
  else inp.accept = 'image/*';
  inp.click();
}

async function onFileInputChange(e) {
  const files = Array.from(e.target.files || []);
  if (!files.length) return;
  await uploadFilesToTarget(filePickTarget, files);
}

function classifyDroppedFile(f) {
  const mime = (f?.type || '').toLowerCase();
  const name = (f?.name || '').toLowerCase();
  if (name.endsWith('.aac')) return 'other';
  if (name.endsWith('.json') || mime === 'application/json') return 'json';
  // tela main: tela_av_latent_v1 clip for --extend (not a video MIME).
  if (name.endsWith('.safetensors')) return 'file';
  if (MEDIA_VIDEO_EXT_RE.test(name)) return 'video';
  if (MEDIA_AUDIO_EXT_RE.test(name)) return 'audio';
  if (MEDIA_IMAGE_EXT_RE.test(name)) return 'image';
  if (!name.includes('.')) {
    if (mime.startsWith('video/')) return 'video';
    if (mime.startsWith('audio/')) return 'audio';
    if (mime.startsWith('image/')) return 'image';
  }
  return 'other';
}

function acceptDroppedFile(target, f) {
  const kind = classifyDroppedFile(f);
  if (target === 'comfyJson') return kind === 'json' ? '' : '请拖入工作流配置文件';
  // R7-04: vidDub / vidExtend use video slots; keep drag-drop accept aligned with pickFile.
  // tela main: vidExtend additionally accepts .safetensors latent clips.
  if (target === 'vidExtend') return (kind === 'video' || kind === 'file') ? '' : '该上传框仅支持视频或 .safetensors 潜空间片段';
  if (target === 'swapVid' || target === 'vidCanvas' || target === 'vidDetectCuts' || target === 'vidDub') return kind === 'video' ? '' : '该上传框仅支持视频文件';
  if (target === 'vidAudio') return kind === 'audio' ? '' : '该上传框仅支持音频文件';
  if (target === 'vidMask' || target === 'upscaleInput' || target === 'vidControl' || target === 'swapControl') return (kind === 'image' || kind === 'video') ? '' : '该上传框仅支持图片或视频文件';
  if (target === 'assetRef') return (kind === 'image' || kind === 'video' || kind === 'audio' || kind === 'file') ? '' : '请拖入图片或音视频或潜空间片段';
  if (target === 'vidMulti' || target === 'refmodSrc' || String(target).startsWith('shotRefmod:')) return (kind === 'image' || kind === 'video' || kind === 'audio') ? '' : '请拖入图片或音视频文件';
  return kind === 'image' ? '' : '该上传框仅支持图片文件';
}

/* Lightweight upload progress overlay; keeps the task banner free for system tasks. */
function showUploadProgress(pct, label) {
  let el = document.getElementById('uploadProgress');
  if (!el) {
    el = document.createElement('div');
    el.id = 'uploadProgress';
    el.style.cssText = 'position:fixed;right:18px;bottom:18px;z-index:99999;min-width:220px;padding:10px 14px;border-radius:10px;background:rgba(15,23,42,.92);color:#fff;font:12px/1.5 system-ui,sans-serif;box-shadow:0 8px 24px rgba(0,0,0,.28);pointer-events:none;';
    document.body.appendChild(el);
  }
  const p = Math.max(0, Math.min(100, Math.round(pct)));
  el.textContent = `${label} ${p}%`;
  el.style.display = '';
  if (p >= 100) {
    const node = el;
    setTimeout(() => { if (node && node.parentNode) node.remove(); }, 1200);
  }
}

/* W2 fallback: use FileReader.readAsArrayBuffer when arrayBuffer() is unavailable. */
async function readFileBuffer(f, start, end) {
  const part = (typeof f.slice === 'function' && Number.isFinite(end)) ? f.slice(start, end) : f;
  if (typeof part.arrayBuffer === 'function') {
    try { return await part.arrayBuffer(); } catch (_) { /* 回退 FileReader */ }
  }
  return await new Promise((resolve, reject) => {
    const fr = new FileReader();
    fr.onload = () => resolve(fr.result);
    fr.onerror = () => reject(new Error(uploadText('无法读取文件内容，请重新拖入或使用「浏览」选择')));
    fr.readAsArrayBuffer(part);
  });
}

function arrayBufferToBase64(buf) {
  const bytes = new Uint8Array(buf);
  let bin = '';
  const STEP = 0x8000;
  for (let i = 0; i < bytes.length; i += STEP) {
    bin += String.fromCharCode.apply(null, bytes.subarray(i, i + STEP));
  }
  return btoa(bin);
}

/* P2-5: prefer async FileReader data URL (off main-thread encoding),
   fallback to ArrayBuffer + chunked btoa when readAsDataURL is unavailable/fails. */
async function readFileBase64(f, start, end) {
  const part = (typeof f.slice === 'function' && Number.isFinite(end)) ? f.slice(start, end) : f;
  if (typeof FileReader !== 'undefined' && part && typeof part === 'object' && typeof part.size === 'number') {
    try {
      const dataUrl = await new Promise((resolve, reject) => {
        const fr = new FileReader();
        fr.onload = () => resolve(String(fr.result || ''));
        fr.onerror = () => reject(new Error(uploadText('无法读取文件内容，请重新拖入或使用「浏览」选择')));
        if (typeof fr.readAsDataURL === 'function') fr.readAsDataURL(part);
        else reject(new Error('readAsDataURL unavailable'));
      });
      const comma = dataUrl.indexOf(',');
      if (comma >= 0) return dataUrl.slice(comma + 1);
    } catch (_) { /* fallback path */ }
  }
  const buf = await readFileBuffer(f, start, end);
  return arrayBufferToBase64(buf);
}

/* Stable upload session id: re-dragging the same file reuses the same spool session
   so completed chunks are overwritten/resumed instead of leaking orphan dirs. */
function uploadSessionId(f, size) {
  const src = `${f.name || 'upload.bin'}|${size}|${Number(f.lastModified || 0)}`;
  let h = 2166136261 >>> 0;
  for (let i = 0; i < src.length; i++) {
    h = Math.imul(h ^ src.charCodeAt(i), 16777619) >>> 0;
  }
  return `u${size}_${h.toString(36)}`;
}

async function invokeUploadWithRetry(invoke, cmd, args, attempts = 3) {
  let lastErr;
  for (let i = 0; i < attempts; i++) {
    try {
      return await invoke(cmd, args);
    } catch (err) {
      lastErr = err;
      if (i + 1 < attempts) {
        await new Promise((resolve) => setTimeout(resolve, 250 * (i + 1)));
      }
    }
  }
  throw lastErr;
}

/* Content channel: <=8 MiB inline; >8 MiB chunked Rust spool; >2 GiB friendly Browse hint. */
async function uploadByContent(invoke, f) {
  const name = f.name || 'upload.bin';
  const size = Number(f.size || 0);
  if (size > UPLOAD_DRAG_HARD_MAX) {
    throw new Error(uploadText('文件超过 2GB，请通过「浏览」添加'));
  }
  if (size <= UPLOAD_INLINE_MAX) {
    showUploadProgress(5, uploadText('正在读取文件…'));
    const b64 = await readFileBase64(f, 0, size || undefined);
    showUploadProgress(60, uploadText('正在上传（{pct}%）', { pct: 60 }));
    const data = await invokeUploadWithRetry(invoke, 'api_upload_bytes', {
      bytesB64: b64, targetName: name, uploadId: null, chunkIndex: null, chunkTotal: null,
    });
    showUploadProgress(100, uploadText('已添加到 {target}', { target: name }));
    return data;
  }
  const uploadId = uploadSessionId(f, size);
  const total = Math.ceil(size / UPLOAD_CHUNK_SIZE);
  let last = null;
  for (let i = 0; i < total; i++) {
    const start = i * UPLOAD_CHUNK_SIZE;
    const end = Math.min(size, start + UPLOAD_CHUNK_SIZE);
    const pct = Math.round(i * 100 / total);
    showUploadProgress(pct, uploadText('正在上传（{pct}%）', { pct }));
    const b64 = await readFileBase64(f, start, end);
    last = await invokeUploadWithRetry(invoke, 'api_upload_bytes', {
      bytesB64: b64, targetName: name, uploadId, chunkIndex: i, chunkTotal: total,
    });
  }
  showUploadProgress(100, uploadText('已添加到 {target}', { target: name }));
  return last;
}

async function uploadOneFile(f, invoke) {
  try {
    let data;
    if (typeof invoke === 'function') {
      // Browse (api_pick_file) gives an absolute path -> api_upload; drops use content channel.
      const filePath = typeof f.path === 'string' ? f.path : '';
      data = filePath
        ? await invoke('api_upload', { filePath, targetName: f.name || filePathBaseName(filePath) })
        : await uploadByContent(invoke, f);
    } else {
      const fd = new FormData();
      fd.append('file', f);
      const resp = await fetch('/api/upload', { method: 'POST', body: fd });
      data = await resp.json();
      if (!resp.ok) throw new Error(data.detail || uploadText('上传失败'));
    }
    if (!data || !data.path) throw new Error(uploadText('上传失败'));
    return data;
  } catch (err) {
    toast(uploadErrDetail(err));
    return null;
  }
}

async function uploadFilesToTarget(target, fileList) {
  const raw = Array.from(fileList || []);
  if (!target || !raw.length) return;
  if (target === 'comfyJson') {
    const err = acceptDroppedFile(target, raw[0]);
    if (err) { toast(err); return; }
    let txt;
    if (typeof raw[0].text === 'function') {
      txt = await raw[0].text();
    } else {
      txt = await new Promise((resolve, reject) => {
        const fr = new FileReader();
        fr.onload = () => resolve(String(fr.result || ''));
        fr.onerror = () => reject(new Error(uploadText('无法读取文件内容，请重新拖入或使用「浏览」选择')));
        fr.readAsText(raw[0]);
      });
    }
    document.getElementById('comfyJsonInput').value = txt;
    parseComfyJson();
    return;
  }
  const isShotRm = String(target).startsWith('shotRefmod:');
  const files = uploadAllowMulti(target) ? raw : [raw[0]];
  const invoke = tauriInvoke();
  const results = new Array(files.length).fill(null);
  // P-3: bounded-concurrency uploads, preserving original selection order on apply.
  let nextIndex = 0;
  const worker = async () => {
    while (true) {
      const idx = nextIndex++;
      if (idx >= files.length) return;
      const f = files[idx];
      const typeErr = acceptDroppedFile(target, f);
      if (typeErr) { toast(typeErr); continue; }
      results[idx] = await uploadOneFile(f, invoke);
    }
  };
  const workers = Array.from({ length: Math.min(UPLOAD_FILE_CONCURRENCY, files.length) }, () => worker());
  await Promise.all(workers);
  const batchShotRm = [];
  const batchAssetRefs = [];
  for (const data of results) {
    if (!data || !data.path) continue;
    if (isShotRm) {
      batchShotRm.push({ path: data.path, url: data.url, name: data.orig_name, media_type: data.media_type });
    } else if (target === 'assetRef') {
      batchAssetRefs.push({
        path: data.path, url: data.url, name: data.orig_name || data.filename || '',
        media_type: data.media_type || 'image', category: 'other',
        meta: data.meta || null, thumb_url: data.thumb_url || '',
      });
    } else {
      applyUploadedFile(target, data);
    }
  }
  // P-2: batch asset-library imports persist + emit one change event instead of O(N) full rerenders.
  if (target === 'assetRef' && batchAssetRefs.length) addWorkbenchAssetRefs(batchAssetRefs);
  if (isShotRm && batchShotRm.length) {
    const shotIdx = Number(target.split(':')[1]);
    openRefmodModal('video', { shotIdx, prefillRefs: batchShotRm });
  }
}

/* Window-level drop fallback (W6): open modal first, then current tab mapping.
   File kind is considered so videos land in a video-accepting target. */
function resolveFallbackDropTarget(fileList) {
  const isOpen = (id) => typeof document.getElementById(id)?.classList?.contains === 'function'
    && document.getElementById(id).classList.contains('open');
  if (isOpen('refmodModal')) return 'refmodSrc';
  if (isOpen('comfyModal')) return 'comfyJson';
  const first = Array.from(fileList || [])[0];
  const kind = first ? classifyDroppedFile(first) : '';
  if (task === 'swap') return kind === 'video' ? 'swapVid' : 'swapRole';
  if (task === 'video') {
    // vidCanvas only accepts video; audio must go to the existing vidAudio target.
    if (kind === 'audio') return 'vidAudio';
    // R9-01: tela main latent clips (.safetensors) belong to --extend, never vidSingle (image-only).
    if (kind === 'file') return 'vidExtend';
    return kind === 'video' ? 'vidCanvas' : 'vidSingle';
  }
  const byTask = { image: 'imgRef', upscale: 'upscaleInput' };
  return byTask[task] || 'imgRef';
}

function dropTargetLabel(target) {
  const labels = {
    swapRole: '换人角色图', vidSingle: '单图参考', imgRef: '参考图片', upscaleInput: '待超分素材',
    refmodSrc: '参考素材', comfyJson: '工作流配置', swapVid: '换人视频', vidCanvas: '视频素材', vidMulti: '多参',
    imgMask: '图片遮罩', vidMask: '视频遮罩', vidAudio: '音频', swapExtra: '额外参考图', assetRef: '参考素材',
    vidFirst: '首帧', vidLast: '尾帧', shotsRef: '全局参考图', vidDub: '待配音原视频', vidExtend: '前续视频片段',
  };
  return labels[target] || target;
}

function showDropOverlay(target) {
  let el = document.getElementById('globalDropOverlay');
  if (!el) {
    el = document.createElement('div');
    el.id = 'globalDropOverlay';
    el.style.cssText = 'position:fixed;inset:0;z-index:99998;display:none;align-items:center;justify-content:center;background:rgba(37,99,235,.10);border:3px dashed #3b82f6;color:#1d4ed8;font:700 18px/1.5 system-ui,sans-serif;pointer-events:none;';
    document.body.appendChild(el);
  }
  el.textContent = uploadText('松开以添加到') + ' ' + dropTargetLabel(target);
  if (!el.style) el.style = {};
  el.style.display = 'flex';
}

function hideDropOverlay() {
  const el = document.getElementById('globalDropOverlay');
  if (el) {
    if (!el.style) el.style = {};
    el.style.display = 'none';
  }
}

function bindDropZones() {
  if (window._dropZonesBound) return;
  window._dropZonesBound = true;
  let activeDrop = null;
  const clearDrop = () => {
    if (activeDrop) { activeDrop.classList.remove('dragover'); activeDrop = null; }
  };
  const findDropTarget = (node) => {
    if (activeRefDrag) return null;
    const drop = node?.closest?.('.drop[onclick*="pickFile("]');
    if (!drop) return null;
    const m = (drop.getAttribute('onclick') || '').match(/pickFile\('([^']+)'\)/);
    return m ? { drop, target: m[1] } : null;
  };
  const hasFiles = (dt) => !activeRefDrag && !!dt && Array.from(dt.types || []).includes('Files');

  document.addEventListener('dragenter', (e) => {
    if (!hasFiles(e.dataTransfer)) return;
    e.preventDefault();
    const hit = findDropTarget(e.target);
    if (activeDrop && activeDrop !== hit?.drop) clearDrop();
    if (hit) { activeDrop = hit.drop; activeDrop.classList.add('dragover'); }
    showDropOverlay(hit?.target || resolveFallbackDropTarget(e.dataTransfer?.files));
  });
  document.addEventListener('dragover', (e) => {
    if (!hasFiles(e.dataTransfer)) return;
    // Bug H: whole-window drop takeover; never set dropEffect='none' outside drop zones.
    e.preventDefault();
    e.dataTransfer.dropEffect = 'copy';
    const hit = findDropTarget(e.target);
    if (activeDrop && activeDrop !== hit?.drop) clearDrop();
    if (hit) { activeDrop = hit.drop; activeDrop.classList.add('dragover'); }
    showDropOverlay(hit?.target || resolveFallbackDropTarget(e.dataTransfer?.files));
  });
  document.addEventListener('dragleave', (e) => {
    if (!e.relatedTarget) { clearDrop(); hideDropOverlay(); }
    else if (activeDrop && !activeDrop.contains(e.relatedTarget)) clearDrop();
  });
  document.addEventListener('drop', (e) => {
    const hit = findDropTarget(e.target);
    clearDrop();
    hideDropOverlay();
    if (!hasFiles(e.dataTransfer)) return;
    e.preventDefault();
    e.stopPropagation();
    const files = e.dataTransfer?.files;
    if (!files?.length) return;
    const target = hit?.target || resolveFallbackDropTarget(files);
    if (!hit) toast(uploadText('已添加到 {target}', { target: dropTargetLabel(target) }));
    uploadFilesToTarget(target, files);
  });
}

function _classifyRatioJs(w, h) {
  if (!w || !h) return '';
  const r = w / h;
  if (r >= 2.05) return '21:9';
  if (r >= 1.55) return '16:9';
  if (r >= 1.15) return '4:3';
  if (r <= 0.65) return '9:16';
  if (r <= 0.88) return '3:4';
  return '1:1';
}

function applySuggestedMediaAspect(kind, meta, fallbackUrl = '') {
  const applyAsp = (asp, w, h) => {
    if (!asp) return;
    if (kind === 'video') {
      if (state.video.aspect !== 'custom' && state.video.aspect !== asp) {
        syncVidField('aspect', asp);
        toast(`已按素材尺寸${w && h ? ` (${w}×${h})` : ''} 自动切换视频比例为 ${asp}`);
      }
    } else if (kind === 'image') {
      if (state.image.aspect !== 'custom' && state.image.aspect !== asp) syncImgField('aspect', asp);
    }
  };
  if (meta && meta.probed && meta.suggested_aspect) {
    applyAsp(meta.suggested_aspect, meta.width, meta.height);
    return;
  }
  if (fallbackUrl && typeof Image === 'function') {
    const img = new Image();
    img.onload = () => {
      const w = img.naturalWidth || 0;
      const h = img.naturalHeight || 0;
      const asp = _classifyRatioJs(w, h);
      if (asp) applyAsp(asp, w, h);
    };
    img.src = fallbackUrl;
  }
}

function applyUploadedFile(target, d) {
  if (target === 'swapRole') {
    state.swap.rolePath = d.path; state.swap.roleUrl = d.url; state.swap.roleName = d.orig_name;
    renderSwapDrops();
    updateSwapPinsHint();
    if (state.swap.engine !== 'viggle_edit' && appStatus?.llm_enabled && appStatus?.config?.llm_auto_analyze) aiAnalyzeSwap('role');
  } else if (target === 'swapVid') {
    state.swap.vidPath = d.path; state.swap.vidUrl = d.url; state.swap.vidName = d.orig_name; state.swap.vidMeta = d.meta;
    const vDur = Number(d.meta?.duration || 0);
    if (vDur > 0) {
      if (vDur <= 5.5) syncSwapField('start', 0);
      else if ((state.swap.startSec || 0) + 5.17 > vDur) syncSwapField('start', Math.max(0, Math.floor((vDur - 5.2) * 2) / 2));
    }
    renderSwapDrops();
    syncSwapField('aspect', state.swap.aspect);
    if (state.swap.engine !== 'viggle_edit' && appStatus?.llm_enabled && appStatus?.config?.llm_auto_analyze) aiAnalyzeSwap('video');
  } else if (target === 'swapExtra') {
    const dup = state.swap.extraRefs.some(x => (d.path && x.path === d.path) || (d.url && x.url === d.url));
    if (!dup && state.swap.extraRefs.length < 6) state.swap.extraRefs.push({ path: d.path, url: d.url, name: d.orig_name, role: 'outfit', customRole: '' });
    renderSwapExtraList();
  } else if (target === 'swapMask') {
    state.swap.maskPath = d.path; state.swap.maskName = d.orig_name;
    document.getElementById('psMaskBtn').textContent = d.orig_name;
    document.getElementById('psMaskClr').classList.remove('hidden');
  } else if (target === 'vidSingle') {
    state.video.singlePath = d.path; state.video.singleUrl = d.url; state.video.singleName = d.orig_name; state.video.singleMeta = d.meta || null;
    renderVidDrops();
    applySuggestedMediaAspect('video', d.meta, d.url);
  } else if (target === 'vidDub') {
    // v0.5.0：无损配音原视频（--dub）
    state.video.dubVideo = d.path; state.video.dubName = d.orig_name;
    ['bVidDubName', 'pVidDubName'].forEach(id => { const el = document.getElementById(id); if (el) el.textContent = d.orig_name; });
    updateCli();
  } else if (target === 'vidExtend') {
    // v0.5.0：音画续写前续片段（--extend）
    state.video.extendClip = d.path; state.video.extendName = d.orig_name;
    ['bVidExtendName', 'pVidExtendName'].forEach(id => { const el = document.getElementById(id); if (el) el.textContent = d.orig_name; });
    // R9-01: window-level drop of a latent clip routes here even outside extend mode.
    if (task === 'video' && state.video.submode !== 'extend') setVidSubmode('extend');
    updateCli();
  } else if (target === 'vidMulti') {
    if (state.video.multiItems.some(x => (d.path && x.path === d.path) || (d.url && x.url === d.url))) return;
    const imgCount = state.video.multiItems.filter(x => x.media_type === 'image').length;
    const vidCount = state.video.multiItems.filter(x => x.media_type === 'video').length;
    const audCount = state.video.multiItems.filter(x => x.media_type === 'audio').length;
    if (d.media_type === 'image' && imgCount >= 9) {
      toast('多参模式最多支持 9 张参考图片'); return;
    }
    if (d.media_type === 'video' && vidCount >= 16) {
      toast('多视频参考上限为 16 个视频'); return;
    }
    if (d.media_type === 'audio' && audCount >= 16) {
      toast('多参模式最多 16 个参考音频'); return;
    }
    state.video.multiItems.push({ path: d.path, url: d.url, name: d.orig_name, media_type: d.media_type });
    renderVidMultiList();
  } else if (target === 'shotsRef') {
    // BASE-09：全局参考图（≤9），编译期 --ref / ref2va 路由由 argv.rs 处理。
    try { addShotsRef({ path: d.path, url: d.url, name: d.orig_name, media_type: d.media_type }); } catch {}
  } else if (target === 'assetRef') {
    // Workbench asset center: register reference material (character/scene/prop) while keeping upload path for storyboard global refs.
    try {
      addWorkbenchAssetRef({
        path: d.path, url: d.url, name: d.orig_name || d.filename || '',
        media_type: d.media_type || 'image', category: 'other',
        meta: d.meta || null, thumb_url: d.thumb_url || '',
      });
    } catch {}
  } else if (target === 'vidFirst') {
    const hadFirst = !!state.video.firstPath;
    state.video.firstPath = d.path; state.video.firstUrl = d.url; state.video.firstName = d.orig_name; state.video.firstMeta = d.meta || null;
    renderVidDrops();
    if (!hadFirst || !state.video.lastPath) applySuggestedMediaAspect('video', d.meta, d.url);
    if (state.video.submode === 'shots') renderShotCards();
  } else if (target === 'vidLast') {
    state.video.lastPath = d.path; state.video.lastUrl = d.url; state.video.lastName = d.orig_name; state.video.lastMeta = d.meta || null;
    renderVidDrops();
    if (!state.video.firstPath) applySuggestedMediaAspect('video', d.meta, d.url);
  } else if (target.startsWith('shotFirst:') || target.startsWith('shotLast:')) {
    const idx = Number(target.split(':')[1]);
    const sh = (state.video.shots || [])[idx];
    if (sh) {
      if (target.startsWith('shotFirst:')) {
        sh.first_frame = d.path; sh.first_url = d.url; sh.first_name = d.orig_name;
        if (idx > 0 && sh.chain !== false) {
          sh.chain = false;
          toast('已指定首帧图，自动关闭承接上一镜');
        }
      } else {
        sh.last_frame = d.path; sh.last_url = d.url; sh.last_name = d.orig_name;
      }
      renderShotCards();
      updateStepSummaries();
    }
  } else if (target === 'vidAudio') {
    state.video.audioPath = d.path; state.video.audioName = d.orig_name;
    document.getElementById('pvAudioBtn').textContent = d.orig_name;
  } else if (target === 'vidCanvas') {
    state.video.canvasPath = d.path; state.video.canvasUrl = d.url; state.video.canvasName = d.orig_name;
    renderInpaintDrops('video');
    applySuggestedMediaAspect('video', d.meta, d.url);
  } else if (target === 'vidMask') {
    state.video.maskPath = d.path; state.video.maskUrl = d.url; state.video.maskName = d.orig_name;
    renderInpaintDrops('video');
  } else if (target === 'imgCanvas') {
    state.image.canvasPath = d.path; state.image.canvasUrl = d.url; state.image.canvasName = d.orig_name;
    renderInpaintDrops('image');
  } else if (target === 'imgMask') {
    state.image.maskPath = d.path; state.image.maskUrl = d.url; state.image.maskName = d.orig_name;
    renderInpaintDrops('image');
  } else if (target === 'refmodSrc') {
    const dup = refmodDraftRefs.some(x => (d.path && x.path === d.path) || (d.url && x.url === d.url));
    if (!dup && refmodDraftRefs.length < 64) refmodDraftRefs.push({ path: d.path, url: d.url, name: d.orig_name, media_type: d.media_type });
    renderRefmodDraftList();
  } else if (target === 'imgRef') {
    const dup = state.image.refs.some(x => (d.path && x.path === d.path) || (d.url && x.url === d.url));
    if (!dup && state.image.refs.length < 9) state.image.refs.push({ path: d.path, url: d.url, name: d.orig_name });
    renderImgRefList();
  } else if (target === 'vidControl') {
    state.video.controlMedia = d.path; state.video.controlName = d.orig_name;
    if (!state.video.controlnet || state.video.controlnet === 'off') state.video.controlnet = 'auto';
    renderControlUi('video');
    schedulePreview();
  } else if (target === 'swapControl') {
    state.swap.controlMedia = d.path; state.swap.controlName = d.orig_name;
    if (!state.swap.controlnet || state.swap.controlnet === 'off') state.swap.controlnet = 'auto';
    renderControlUi('swap');
    schedulePreview();
  } else if (target === 'vidDetectCuts') {
    applyDetectedCutsFromVideo(d.path);
    return;
  } else if (target === 'upscaleInput') {
    state.upscale.inputPath = d.path;
    state.upscale.inputUrl = d.url;
    state.upscale.inputName = d.orig_name;
    state.upscale.inputMediaType = d.media_type || (/\.(mp4|mov|mkv|webm|avi)$/i.test(d.orig_name || '') ? 'video' : 'image');
    state.upscale.inputMeta = d.meta || null;
    renderUpscaleDrops();
  }
  updateCli();
}

function clearSwapMask() {
  state.swap.maskPath = ''; state.swap.maskName = '';
  document.getElementById('psMaskBtn').textContent = '选择掩码图';
  document.getElementById('psMaskClr').classList.add('hidden');
  updateCli();
}

/* ================= @ REFERENCE AUTOCOMPLETE & LIGHTBOX ================= */
function _refPopContextEl(el) {
  if (!el) return null;
  if (el.id === 'promptExpandArea') {
    if (el._sourceEl && el._sourceEl.nodeType === 1) return el._sourceEl;
    const srcId = el.dataset?.sourceId || '';
    return srcId ? document.getElementById(srcId) : null;
  }
  return el;
}

function getRefCandidatesForInput(el) {
  const ctx = _refPopContextEl(el) || el;
  const id = ctx?.id || '';
  const shotIdx = (el?.dataset?.shotIdx != null && el.dataset.shotIdx !== '') ? Number(el.dataset.shotIdx) : (ctx?.dataset?.shotIdx != null && ctx.dataset.shotIdx !== '' ? Number(ctx.dataset.shotIdx) : null);
  const out = [];
  const add = (tag, name, url, kind = 'image') => out.push({ tag, name: name || '', url: url || '', kind });
  if (id === 'bVidPrompt' || id === 'pVidPrompt' || shotIdx != null) {
    const v = state.video;
    if (v.submode === 'multiref') {
      let p = 0, vi = 0, au = 0;
      (v.multiItems || []).forEach(it => {
        if (it.media_type === 'video') add(`<Video ${++vi}>`, it.name, '', 'video');
        else if (it.media_type === 'audio') add(`<Audio ${++au}>`, it.name, '', 'audio');
        else add(`<Picture ${++p}>`, it.name, it.url, 'image');
      });
    } else if (v.submode === 'fl2va') {
      if (v.firstUrl) add('<Picture 1>', '首帧 · ' + v.firstName, v.firstUrl, 'image');
      if (v.lastUrl) add('<Picture 2>', '尾帧 · ' + v.lastName, v.lastUrl, 'image');
    } else if (v.submode === 'inpaint') {
      if (v.canvasUrl) add('<Picture 1>', '重绘底图 · ' + (v.canvasName || 'canvas'), v.canvasUrl, 'image');
      if (v.maskUrl) add('<Picture 2>', '重绘遮罩 · ' + (v.maskName || 'mask'), v.maskUrl, 'image');
      if (v.singleUrl) add('<Picture 3>', v.singleName, v.singleUrl, 'image');
    } else if (v.submode === 'extend') {
      add('<Video 1>', (v.extendName || '前续片段') + '（续写衔接）', '', 'video');
      if (v.singleUrl) add('<Picture 1>', v.singleName, v.singleUrl, 'image');
    } else if (v.submode === 'dub') {
      add('<Video 1>', (v.dubName || '待配音原视频') + '（无损画面）', '', 'video');
    } else if (v.singleUrl) {
      add('<Picture 1>', v.singleName, v.singleUrl, 'image');
    }
    if (shotIdx != null) {
      const sh = (v.shots || [])[shotIdx];
      if (sh?.first_url) add('<Picture 1>', '本镜首帧 · ' + (sh.first_name || _shotBaseName(sh.first_frame)), sh.first_url, 'image');
      if (sh?.last_url) add('<Picture 2>', '本镜尾帧 · ' + (sh.last_name || _shotBaseName(sh.last_frame)), sh.last_url, 'image');
      if (v.firstUrl && !sh?.first_url) add('<Picture 1>', '顶部首帧 · ' + v.firstName, v.firstUrl, 'image');
      if (v.lastUrl && !sh?.last_url) add('<Picture 2>', '顶部尾帧 · ' + v.lastName, v.lastUrl, 'image');
    }
  } else if (id === 'bSwapEditPrompt' || id === 'pSwapCustomPrompt' || id === 'bSwapSceneNote' || id === 'pSwapSceneNote') {
    if (state.swap.roleUrl) add('<Picture 1>', state.swap.roleName || '角色图', state.swap.roleUrl, 'image');
    (state.swap.extraRefs || []).forEach((x, i) => add(`<Picture ${i + 2}>`, x.name, x.url, 'image'));
    if (state.swap.vidUrl) add('<Video 1>', state.swap.vidName || '原视频', '', 'video');
  } else if (id === 'bImgPrompt' || id === 'pImgPrompt') {
    (state.image.refs || []).forEach((x, i) => add(`<Picture ${i + 1}>`, x.name, x.url, 'image'));
    if (state.image.canvasUrl) add('<Picture 1>', '待修改底图 · ' + (state.image.canvasName || 'canvas'), state.image.canvasUrl, 'image');
  }
  return out;
}

const refPopState = { el: null, at: 0, items: [], idx: 0 };
let refPopHideTimer = null;

function clearRefPopHideTimer() {
  if (refPopHideTimer) { clearTimeout(refPopHideTimer); refPopHideTimer = null; }
}

function hideRefPop() {
  clearRefPopHideTimer();
  const box = document.getElementById('refPop');
  if (box) box.classList.remove('show');
  refPopState.el = null; refPopState.items = []; refPopState.idx = 0;
}

function renderRefPop() {
  const box = document.getElementById('refPop');
  if (!box || !refPopState.el) return;
  const items = refPopState.items;
  const head = items[0]?.off ? '' : '<div class="rh">插入素材引用 · ↑↓ 选择，Enter 确认，Esc 取消</div>';
  box.innerHTML = head + items.map((it, i) => {
    if (it.off) return `<div class="ri off"><span class="nm">${esc(it.name)}</span></div>`;
    const sw = it.url
      ? `<img src="${esc(it.url)}" alt="" />`
      : `<div class="swatch" style="min-width:26px;height:26px;padding:0 5px;font-size:10px;background:${it.kind === 'video' ? '#0EA5E9' : '#7C3AED'};">${it.kind === 'video' ? '视频' : '音频'}</div>`;
    return `<div class="ri${i === refPopState.idx ? ' on' : ''}" data-i="${i}">${sw}<span class="tg mono" data-i18n-skip>${esc(it.tag)}</span><span class="nm" data-i18n-skip>${esc(it.name)}</span></div>`;
  }).join('');
  box.classList.add('show');
  const r = refPopState.el.getBoundingClientRect();
  const bh = Math.min(box.offsetHeight || 160, 260);
  const bw = Math.min(box.offsetWidth || 320, 380);
  box.style.left = Math.round(Math.max(10, Math.min(r.left + 8, window.innerWidth - bw - 12))) + 'px';
  const below = r.bottom + 5;
  const topPos = (below + bh + 10 <= window.innerHeight) ? below : Math.max(64, r.top - bh - 5);
  box.style.top = Math.round(topPos) + 'px';
  box.querySelectorAll('.ri[data-i]').forEach(node => {
    node.addEventListener('mousedown', ev => { ev.preventDefault(); pickRefItem(Number(node.dataset.i)); });
  });
}

function updateRefPop(ta) {
  clearRefPopHideTimer();
  const pos = ta.selectionStart ?? 0;
  const m = ta.value.slice(0, pos).match(/(^|[^\w@＠])[@＠]([^\s\n@＠]{0,20})$/u);
  if (!m) { hideRefPop(); return; }
  const at = pos - m[2].length - 1;
  const all = getRefCandidatesForInput(ta);
  const q = m[2].toLowerCase();
  let items = q ? all.filter(x => (x.tag + ' ' + x.name).toLowerCase().includes(q)) : all.slice();
  if (!all.length) items = [{ tag: '', name: '当前尚未上传参考素材，请先在上方添加图片或视频', url: '', off: true }];
  else if (!items.length) { hideRefPop(); return; }
  refPopState.el = ta; refPopState.at = at; refPopState.items = items; refPopState.idx = 0;
  renderRefPop();
}

function pickRefItem(i) {
  const it = refPopState.items[i], ta = refPopState.el;
  if (!it || it.off || !ta) return;
  clearRefPopHideTimer();
  const at = refPopState.at, pos = ta.selectionStart ?? ta.value.length;
  const txt = ta.value.slice(0, at) + it.tag + ' ' + ta.value.slice(pos);
  hideRefPop();
  if (ta.id === 'promptExpandArea') {
    ta.value = txt;
    onPromptExpandInput();
    // Sync back to source prompt; onPromptExpandInput dispatches input on the source element.
  } else if (ta.id === 'bVidPrompt' || ta.id === 'pVidPrompt') syncVidField('prompt', txt);
  else if (ta.id === 'bSwapEditPrompt' || ta.id === 'pSwapCustomPrompt') syncSwapField('customPrompt', txt);
  else if (ta.id === 'bSwapSceneNote' || ta.id === 'pSwapSceneNote') syncSwapField('sceneNote', txt);
  else if (ta.id === 'bImgPrompt' || ta.id === 'pImgPrompt') syncImgField('prompt', txt);
  else if (ta.dataset?.shotIdx != null && ta.dataset.shotIdx !== '') {
    ta.value = txt;
    syncShotField(Number(ta.dataset.shotIdx), 'prompt', txt);
  } else {
    ta.value = txt;
    ta.dispatchEvent?.(new Event('input', { bubbles: true }));
  }
  ta.focus();
  const np = at + it.tag.length + 1;
  try { ta.setSelectionRange(np, np); } catch {}
}

function bindRefAutocomplete(ta) {
  if (!ta || ta._refAutoBound) return;
  ta._refAutoBound = true;
  let composing = false;
  ta.addEventListener('compositionstart', () => { composing = true; });
  ta.addEventListener('compositionend', () => { composing = false; updateRefPop(ta); });
  ta.addEventListener('input', (e) => { if (composing || e?.isComposing) return; updateRefPop(ta); });
  ta.addEventListener('click', () => updateRefPop(ta));
  ta.addEventListener('keyup', (e) => { if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') updateRefPop(ta); });
  ta.addEventListener('keydown', e => {
    const box = document.getElementById('refPop');
    if (!box?.classList.contains('show') || refPopState.el !== ta) return;
    if (refPopState.items[0]?.off) { if (e.key === 'Escape') { e.preventDefault(); hideRefPop(); } return; }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const n = refPopState.items.length;
      refPopState.idx = (refPopState.idx + (e.key === 'ArrowDown' ? 1 : n - 1)) % n;
      renderRefPop();
    } else if (e.key === 'Enter' || e.key === 'Tab') {
      e.preventDefault(); pickRefItem(refPopState.idx);
    } else if (e.key === 'Escape') {
      e.preventDefault(); hideRefPop();
    }
  });
  ta.addEventListener('blur', () => {
    clearRefPopHideTimer();
    refPopHideTimer = setTimeout(() => {
      const ae = document.activeElement;
      if (ae && (ae.closest?.('#refPop') || ae === refPopState.el)) return;
      hideRefPop();
    }, 180);
  });
}

const lbState = { scale: 1, tx: 0, ty: 0, compare: false, src: '', sourceSrc: '', name: '', curtain: 50, drag: null };

function _lbApply() {
  const wrap = document.getElementById('lbZoomWrap');
  if (wrap) wrap.style.transform = `translate(${lbState.tx}px, ${lbState.ty}px) scale(${lbState.scale})`;
  const top = document.getElementById('lbCurtainTop');
  const line = document.getElementById('lbCurtainLine');
  const showCmp = !!lbState.compare && !!lbState.sourceSrc;
  top?.classList.toggle('hidden', !showCmp);
  line?.classList.toggle('hidden', !showCmp);
  document.getElementById('lbCompareHint')?.classList.toggle('hidden', !showCmp);
  if (showCmp && top && line) {
    top.style.clipPath = `inset(0 ${100 - lbState.curtain}% 0 0)`;
    line.style.left = lbState.curtain + '%';
  }
}

function previewBySrc(src, name, sourceSrc = '') {
  if (!src) return;
  lbState.src = src; lbState.name = name || ''; lbState.sourceSrc = sourceSrc || '';
  lbState.compare = !!sourceSrc;
  lbState.scale = 1; lbState.tx = 0; lbState.ty = 0; lbState.curtain = 50;
  const img = document.getElementById('imgLightboxImg');
  if (img) img.src = src;
  const srcImg = document.getElementById('imgLightboxSrc');
  if (srcImg) srcImg.src = sourceSrc || '';
  document.getElementById('imgLightboxName').textContent = name || '';
  document.getElementById('imgLightbox').classList.add('show');
  _lbApply();
}

function previewUpscaleResult() {
  const it = activeStageItem;
  if (!it) return;
  previewBySrc(it.url, it.name || '', it.source_url || '');
}

function previewUpscaleSource() {
  const it = activeStageItem;
  if (!it) return;
  previewBySrc(it.source_url || it.url, it.source_name || '原素材', it.url);
}

function lbResetZoom() { lbState.scale = 1; lbState.tx = 0; lbState.ty = 0; _lbApply(); }
function lbZoom(delta) {
  lbState.scale = Math.max(0.5, Math.min(4, lbState.scale + delta));
  if (lbState.scale <= 1) { lbState.tx = 0; lbState.ty = 0; }
  _lbApply();
}

function thumbAttrs(url, name) {
  return `src="${esc(url)}" data-nm="${esc(name || '')}" onclick="event.stopPropagation();previewBySrc(this.src,this.dataset.nm)" title="点击查看大图"`;
}

function closePreview() {
  const box = document.getElementById('imgLightbox');
  if (!box || !box.classList.contains('show')) return;
  box.classList.remove('show');
  const img = document.getElementById('imgLightboxImg');
  if (img) img.src = '';
  const srcImg = document.getElementById('imgLightboxSrc');
  if (srcImg) srcImg.src = '';
  lbState.compare = false;
  _lbApply();
}

function initLightboxInteractions() {
  const stage = document.getElementById('lbStage');
  if (!stage || stage._lbBound) return;
  stage._lbBound = true;
  stage.addEventListener('wheel', (e) => { e.preventDefault(); lbZoom(e.deltaY < 0 ? 0.25 : -0.25); }, { passive: false });
  stage.addEventListener('dblclick', (e) => {
    e.preventDefault();
    if (lbState.scale === 1) { lbState.scale = 2; _lbApply(); } else lbResetZoom();
  });
  stage.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    lbState.drag = { x: e.clientX, y: e.clientY, tx: lbState.tx, ty: lbState.ty, curtain: lbState.curtain, pan: lbState.scale > 1 };
    try { stage.setPointerCapture?.(e.pointerId); } catch {}
    stage.classList.add('dragging');
  });
  stage.addEventListener('pointermove', (e) => {
    if (!lbState.drag) return;
    const dx = e.clientX - lbState.drag.x;
    const dy = e.clientY - lbState.drag.y;
    if (lbState.drag.pan) {
      lbState.tx = lbState.drag.tx + dx;
      lbState.ty = lbState.drag.ty + dy;
    } else if (lbState.compare && lbState.sourceSrc) {
      const r = stage.getBoundingClientRect();
      const x = ((e.clientX - r.left) / Math.max(1, r.width)) * 100;
      lbState.curtain = Math.max(0, Math.min(100, x));
    }
    _lbApply();
  });
  const end = (e) => {
    if (!lbState.drag) return;
    lbState.drag = null;
    stage.classList.remove('dragging');
    try { stage.releasePointerCapture?.(e.pointerId); } catch {}
  };
  stage.addEventListener('pointerup', end);
  stage.addEventListener('pointercancel', end);
}
document.addEventListener('keydown', e => {
  if (e.key !== 'Escape') return;
  const lb = document.getElementById('imgLightbox');
  if (lb?.classList.contains('show')) { closePreview(); return; }
  const td = document.getElementById('taskDrawerModal');
  if (td?.classList.contains('open')) { closeTaskDrawer(); return; }
  const openMasks = [...document.querySelectorAll('.mask.open')];
  if (openMasks.length) {
    const top = openMasks[openMasks.length - 1];
    // Esc on settings must keep the same dirty-check/autosave semantics as its close button.
    if (top.id === 'settingsModal') closeModalSettingsAutoSave(false);
    else closeModal(top.id);
  }
});

function clearSwapRole() {
  state.swap.rolePath = ''; state.swap.roleUrl = ''; state.swap.roleName = '';
  renderSwapDrops();
  updateSwapPinsHint();
  schedulePreview();
}

function renderSwapDrops() {
  const isEdit = state.swap.engine === 'viggle_edit';
  const hasRefmod = (state.swap.refmods || []).length > 0;
  const rHtml = state.swap.roleUrl
    ? `<img class="drop-thumb" ${thumbAttrs(state.swap.roleUrl, state.swap.roleName)} /><span class="drop-replace" onclick="event.stopPropagation();pickFile('swapRole')">更换</span><div style="display:flex;align-items:center;gap:6px;width:100%;justify-content:space-between;"><span style="font-size:12px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(state.swap.roleName)}</span><button type="button" class="btn btn-sm" onclick="event.stopPropagation();clearSwapRole()">清除</button></div>`
    : (isEdit
        ? `<div class="swatch" style="background:#2563EB;">关键帧</div><div style="font-size:13px;font-weight:600;">编辑参考图 #1${hasRefmod ? '（可选）' : ''}</div><div class="sub">${hasRefmod ? '已挂载 RefMod · 可留空直跑' : '修图后的关键帧'}</div>`
        : `<div class="swatch" style="background:#2563EB;" data-i18n-key="badge.character">角色</div><div style="font-size:13px;font-weight:600;">新角色照片${hasRefmod ? '（可选）' : ''}</div><div class="sub">${hasRefmod ? '已挂载 RefMod · 可留空直跑' : '正面全身 / 半身'}</div>`);
  const durStr = state.swap.vidMeta?.duration ? `${state.swap.vidMeta.width}×${state.swap.vidMeta.height} · ${state.swap.vidMeta.duration}s` : 'MP4 / MOV';
  const vHtml = state.swap.vidUrl
    ? `<video class="drop-thumb" src="${esc(state.swap.vidUrl)}" muted style="cursor:pointer;"></video><span class="drop-replace" onclick="event.stopPropagation();pickFile('swapVid')">更换</span><div style="font-size:12px;font-weight:600;max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(state.swap.vidName)}</div><div class="sub mono">${durStr}</div>`
    : `<div class="swatch" style="background:#0EA5E9;">视频</div><div style="font-size:13px;font-weight:600;">${isEdit ? '待编辑原视频' : '原动作视频'}</div><div class="sub">MP4 / MOV</div>`;
  ['bSwapRoleDrop', 'pSwapRoleDrop'].forEach(id => { const el = document.getElementById(id); if (el) { el.innerHTML = rHtml; el.classList.toggle('filled', !!state.swap.roleUrl); } });
  ['bSwapVidDrop', 'pSwapVidDrop'].forEach(id => { const el = document.getElementById(id); if (el) { el.innerHTML = vHtml; el.classList.toggle('filled', !!state.swap.vidUrl); } });
  updateStepSummaries();
}

const TELA_REF_DRAG_MIME = 'application/x-tela-ref-idx';
let activeRefDrag = null;

function reorderRefList(group, fromIdx, toIdx) {
  const map = {
    swapExtra: { list: () => state.swap.extraRefs, render: () => { renderSwapExtraList(); updateCli(); } },
    vidMulti: { list: () => state.video.multiItems, render: () => { renderVidMultiList(); updateCli(); } },
    imgRef: { list: () => state.image.refs, render: () => { renderImgRefList(); updateCli(); } },
    refmodDraft: { list: () => refmodDraftRefs, render: () => renderRefmodDraftList() },
  };
  const cfg = map[group];
  if (!cfg) return;
  const arr = cfg.list();
  if (!Array.isArray(arr) || fromIdx < 0 || toIdx < 0 || fromIdx >= arr.length || toIdx >= arr.length || fromIdx === toIdx) return;
  const [moved] = arr.splice(fromIdx, 1);
  arr.splice(toIdx, 0, moved);
  cfg.render();
}

function attachRefReorderHandlers(containerIds, group) {
  for (const id of containerIds) {
    const el = document.getElementById(id);
    if (!el || el.dataset.dragBound === '1' || typeof el.addEventListener !== 'function') continue;
    el.dataset.dragBound = '1';
    el.addEventListener('dragstart', (e) => {
      const chip = e.target?.closest?.('.ref-chip[data-ref-idx]');
      if (!chip || chip.dataset.refGroup !== group) return;
      if (['INPUT', 'TEXTAREA', 'SELECT', 'BUTTON'].includes(e.target?.tagName || '')) {
        e.preventDefault();
        return;
      }
      const index = Number(chip.dataset.refIdx);
      if (Number.isNaN(index)) return;
      activeRefDrag = { group, index };
      chip.classList.add('dragging');
      if (e.dataTransfer) {
        e.dataTransfer.effectAllowed = 'move';
        e.dataTransfer.setData(TELA_REF_DRAG_MIME, JSON.stringify({ group, index }));
      }
    });
    el.addEventListener('dragover', (e) => {
      if (!activeRefDrag || activeRefDrag.group !== group) return;
      const chip = e.target?.closest?.('.ref-chip[data-ref-idx]');
      e.preventDefault();
      if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
      el.querySelectorAll('.ref-chip.drag-over').forEach(n => { if (n !== chip) n.classList.remove('drag-over'); });
      if (chip && chip.dataset.refGroup === group && Number(chip.dataset.refIdx) !== activeRefDrag.index) {
        chip.classList.add('drag-over');
      }
    });
    el.addEventListener('dragleave', (e) => {
      const chip = e.target?.closest?.('.ref-chip[data-ref-idx]');
      if (chip && !chip.contains(e.relatedTarget)) chip.classList.remove('drag-over');
    });
    el.addEventListener('drop', (e) => {
      if (!activeRefDrag || activeRefDrag.group !== group) return;
      e.preventDefault();
      e.stopPropagation();
      const chip = e.target?.closest?.('.ref-chip[data-ref-idx]');
      let fromIdx = activeRefDrag.index;
      try {
        const raw = e.dataTransfer?.getData(TELA_REF_DRAG_MIME);
        if (raw) {
          const parsed = JSON.parse(raw);
          if (parsed?.group === group && typeof parsed.index === 'number') fromIdx = parsed.index;
        }
      } catch {}
      const toIdx = chip ? Number(chip.dataset.refIdx) : -1;
      activeRefDrag = null;
      el.querySelectorAll('.ref-chip.dragging,.ref-chip.drag-over').forEach(n => n.classList.remove('dragging', 'drag-over'));
      if (!Number.isNaN(toIdx) && toIdx >= 0 && toIdx !== fromIdx) {
        reorderRefList(group, fromIdx, toIdx);
      }
    });
    el.addEventListener('dragend', () => {
      activeRefDrag = null;
      el.querySelectorAll('.ref-chip.dragging,.ref-chip.drag-over').forEach(n => n.classList.remove('dragging', 'drag-over'));
    });
  }
}

function _refChipOrdHtml(group, i, len) {
  return len > 1
    ? `<span class="ref-ord-btns"><button type="button" class="btn btn-sm" style="padding:1px 5px;font-size:11px;" ${i === 0 ? 'disabled' : ''} onclick="event.stopPropagation();reorderRefList('${group}',${i},${i - 1})" title="上移">↑</button><button type="button" class="btn btn-sm" style="padding:1px 5px;font-size:11px;" ${i === len - 1 ? 'disabled' : ''} onclick="event.stopPropagation();reorderRefList('${group}',${i},${i + 1})" title="下移">↓</button></span>`
    : '';
}

const SWAP_EXTRA_ROLES = [
  { val: 'outfit', label: '服装配饰' },
  { val: 'prop', label: '手持道具' },
  { val: 'bg', label: '背景环境' },
  { val: 'symbol', label: '符号元素' },
  { val: 'face', label: '角色补充' },
  { val: 'other', label: '通用补充' },
  { val: 'custom', label: '自定义...' },
];

function resolveSwapExtraRoles() {
  return (Array.isArray(state.swap.extraRefs) ? state.swap.extraRefs : []).map(item => {
    const role = String(item?.role || 'outfit').trim() || 'outfit';
    if (role === 'custom') return String(item?.customRole || '').trim() || 'other';
    return role;
  });
}

function syncSwapExtraRole(idx, field, val) {
  const item = state.swap.extraRefs[idx];
  if (!item) return;
  if (field === 'role') {
    item.role = val;
    if (val === 'custom' && !item.customRole) item.customRole = '';
    renderSwapExtraList();
  } else if (field === 'customRole') {
    item.customRole = String(val || '');
  }
  updateCli();
}

function renderSwapExtraList() {
  const isRemake = state.swap.engine === 'viggle_swap' || state.swap.engine === 'viggle_edit';
  const len = state.swap.extraRefs.length;
  const html = state.swap.extraRefs.map((x, i) => {
    const role = String(x.role || 'outfit');
    const roleOpts = SWAP_EXTRA_ROLES.map(r => `<option value="${r.val}"${r.val === role ? ' selected' : ''}>${esc(r.label)}</option>`).join('');
    return `
    <div class="ref-chip" draggable="true" data-ref-group="swapExtra" data-ref-idx="${i}" title="可拖动调整参考顺序">
      <div style="display:flex;align-items:center;gap:8px;min-width:0;">
        <span class="ref-drag-handle" data-i18n-skip>⋮⋮</span>
        <img ${thumbAttrs(x.url, x.name)} /><span class="badge b-blue mono">${isRemake ? 'Ref #' + (i + 2) : '&lt;Picture ' + (i + 2) + '&gt;'}</span>
        <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(x.name)}</span>
      </div>
      <div class="ref-role-row">
        <select class="ref-role-sel" onchange="syncSwapExtraRole(${i},'role',this.value)" title="参考用途">${roleOpts}</select>
        ${role === 'custom' ? `<input type="text" class="ref-role-custom" value="${esc(x.customRole || '')}" placeholder="自定义用途" oninput="syncSwapExtraRole(${i},'customRole',this.value)" />` : ''}
        ${!isRemake ? `<select style="width:auto;min-width:66px;padding:2px 4px;font-size:11px;" onchange="setRefItemMod('swapExtra',${i},'sizeMode',this.value)"><option value="">Auto</option><option value="match"${x.sizeMode==='match'?' selected':''} data-i18n-skip>:match</option><option value="max"${x.sizeMode==='max'?' selected':''} data-i18n-skip>:max</option></select>` : ''}
        ${!isRemake ? `<button type="button" class="btn btn-sm${x.promptOnly?' btn-blue':''}" style="padding:1px 6px;font-size:11px;" title="纯语义读入提示词（不编码潜空间）" onclick="event.stopPropagation();toggleRefPromptOnly('swapExtra',${i})" data-i18n-skip>:prompt</button>` : ''}
        ${_refChipOrdHtml('swapExtra', i, len)}
        <button class="btn btn-sm" onclick="event.stopPropagation();state.swap.extraRefs.splice(${i},1);renderSwapExtraList();updateCli()">×</button>
      </div>
    </div>`;
  }).join('');
  ['bSwapExtraList', 'pSwapExtraList'].forEach(id => {
    const el = document.getElementById(id);
    if (el) el.innerHTML = html;
  });
  attachRefReorderHandlers(['bSwapExtraList', 'pSwapExtraList'], 'swapExtra');
  updateSwapPinsHint();
  updateStepSummaries();
}

function _dropDimPill(meta) {
  return (meta && meta.probed && meta.width && meta.height)
    ? `<span class="drop-meta-pill">${meta.width}×${meta.height} · ${esc(meta.suggested_aspect || '')}</span>`
    : '';
}

function renderVidDrops() {
  const sMeta = _dropDimPill(state.video.singleMeta);
  const sHtml = state.video.singleUrl
    ? `<img class="drop-thumb" ${thumbAttrs(state.video.singleUrl, state.video.singleName)} /><span class="drop-replace" onclick="event.stopPropagation();pickFile('vidSingle')">更换</span>${sMeta}<div style="display:flex;align-items:center;gap:8px;width:100%;justify-content:space-between;"><span style="font-size:12px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(state.video.singleName)}</span><button class="btn btn-sm" onclick="event.stopPropagation();state.video.singlePath='';state.video.singleUrl='';state.video.singleName='';state.video.singleMeta=null;renderVidDrops();updateCli()">清除</button></div>`
    : `<div style="font-size:13px;font-weight:600;">拖入一张首帧图（可选）</div><div class="sub">不传图就是纯文字生成有声视频</div>`;
  ['bVidRefDrop', 'pVidRefDrop'].forEach(id => { const el = document.getElementById(id); el.innerHTML = sHtml; el.classList.toggle('filled', !!state.video.singleUrl); });

  const renderFrameSlot = (ids, url, name, meta, kindKey, labelPrefix, emptyTitle, emptySub) => {
    const dimHtml = _dropDimPill(meta);
    const html = url
      ? `<img class="drop-thumb" ${thumbAttrs(url, name)} /><span class="drop-replace" onclick="event.stopPropagation();pickFile('${kindKey === 'first' ? 'vidFirst' : 'vidLast'}')">更换</span>${dimHtml}<div style="display:flex;align-items:center;gap:6px;width:100%;justify-content:space-between;"><span style="font-size:11.5px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;"><span>${labelPrefix}</span><span data-i18n-skip>: </span><span data-i18n-skip>${esc(name)}</span></span><button type="button" class="btn btn-sm" onclick="event.stopPropagation();clearVidFrame('${kindKey}')">清除</button></div>`
      : `<div style="font-weight:600;">${emptyTitle}</div><div class="sub">${emptySub}</div>`;
    ids.forEach(id => {
      const el = document.getElementById(id);
      if (el) { el.innerHTML = html; el.classList.toggle('filled', !!url); }
    });
  };
  renderFrameSlot(['bVidFirstDrop', 'pVidFirstDrop'], state.video.firstUrl, state.video.firstName, state.video.firstMeta, 'first', '首帧', '起始首帧图', '画面起点');
  renderFrameSlot(['bVidLastDrop', 'pVidLastDrop'], state.video.lastUrl, state.video.lastName, state.video.lastMeta, 'last', '尾帧', '结束尾帧图', '画面终点');
  renderFrameSlot(['bShotFirstDrop', 'pShotFirstDrop'], state.video.firstUrl, state.video.firstName, state.video.firstMeta, 'first', '首帧', '开场起步首帧', '可选 · 默认接力起点');
  renderFrameSlot(['bShotLastDrop', 'pShotLastDrop'], state.video.lastUrl, state.video.lastName, state.video.lastMeta, 'last', '尾帧', '最终收尾尾帧', '可选 · 末镜收尾图');
  refreshCompatibilitySelects();
  updateStepSummaries();
}

function clearVidFrame(kindKey) {
  if (kindKey === 'first') {
    state.video.firstPath = ''; state.video.firstUrl = ''; state.video.firstName = ''; state.video.firstMeta = null;
  } else {
    state.video.lastPath = ''; state.video.lastUrl = ''; state.video.lastName = ''; state.video.lastMeta = null;
  }
  renderVidDrops();
  if (state.video.submode === 'shots') renderShotCards();
  updateCli();
}

function renderVidMultiList() {
  let pIdx = 0, vIdx = 0, aIdx = 0;
  const len = state.video.multiItems.length;
  const html = state.video.multiItems.map((it, idx) => {
    let tag = '';
    if (it.media_type === 'video') tag = `<Video ${++vIdx}>`;
    else if (it.media_type === 'audio') tag = `<Audio ${++aIdx}>`;
    else tag = `<Picture ${++pIdx}>`;
    const isAud = it.media_type === 'audio';
    const isImg = !isAud && it.media_type !== 'video';
    const thumb = it.media_type === 'image' ? `<img ${thumbAttrs(it.url, it.name)} />` : `<div class="swatch" style="background:${it.media_type==='video'?'#0EA5E9':'#7C3AED'};">${it.media_type==='video'?'视频':'音频'}</div>`;
    return `<div class="ref-chip" draggable="true" data-ref-group="vidMulti" data-ref-idx="${idx}" title="可拖动调整参考顺序">
      <div style="display:flex;align-items:center;gap:8px;min-width:0;"><span class="ref-drag-handle" data-i18n-skip>⋮⋮</span>${thumb}<span class="badge b-blue mono">${esc(tag)}</span><span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(it.name)}</span></div>
      <div style="display:flex;align-items:center;gap:4px;flex-shrink:0;">
        ${isImg ? `<select style="width:auto;min-width:66px;padding:2px 4px;font-size:11px;" onchange="setRefItemMod('vidMulti',${idx},'sizeMode',this.value)"><option value="">Auto</option><option value="match"${it.sizeMode==='match'?' selected':''} data-i18n-skip>:match</option><option value="max"${it.sizeMode==='max'?' selected':''} data-i18n-skip>:max</option></select>` : ''}
        ${!isAud ? `<button type="button" class="btn btn-sm${it.promptOnly?' btn-blue':''}" style="padding:1px 6px;font-size:11px;" title="纯语义读入提示词（不编码潜空间）" onclick="event.stopPropagation();toggleRefPromptOnly('vidMulti',${idx})" data-i18n-skip>:prompt</button>` : ''}
        ${_refChipOrdHtml('vidMulti', idx, len)}
        <button class="btn btn-sm" onclick="event.stopPropagation();state.video.multiItems.splice(${idx},1);renderVidMultiList();updateCli()">×</button>
      </div>
    </div>`;
  }).join('');
  document.getElementById('bVidMultiList').innerHTML = html;
  document.getElementById('pVidMultiList').innerHTML = html;
  attachRefReorderHandlers(['bVidMultiList', 'pVidMultiList'], 'vidMulti');
  updateStepSummaries();
}

function renderImgRefList() {
  const len = state.image.refs.length;
  const html = state.image.refs.map((x, i) => `
    <div class="ref-chip" draggable="true" data-ref-group="imgRef" data-ref-idx="${i}" title="可拖动调整参考顺序">
      <div style="display:flex;align-items:center;gap:8px;min-width:0;">
        <span class="ref-drag-handle" data-i18n-skip>⋮⋮</span>
        <img ${thumbAttrs(x.url, x.name)} /><span class="badge b-blue mono">&lt;Picture ${i+1}&gt;</span>
        <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(x.name)}</span>
      </div>
      <div style="display:flex;align-items:center;gap:4px;flex-shrink:0;">
        <select style="width:auto;min-width:66px;padding:2px 4px;font-size:11px;" onchange="setRefItemMod('imgRef',${i},'sizeMode',this.value)"><option value="">Auto</option><option value="match"${x.sizeMode==='match'?' selected':''} data-i18n-skip>:match</option><option value="max"${x.sizeMode==='max'?' selected':''} data-i18n-skip>:max</option></select>
        <button type="button" class="btn btn-sm${x.promptOnly?' btn-blue':''}" style="padding:1px 6px;font-size:11px;" title="纯语义读入提示词（不编码潜空间）" onclick="event.stopPropagation();toggleRefPromptOnly('imgRef',${i})" data-i18n-skip>:prompt</button>
        ${_refChipOrdHtml('imgRef', i, len)}
        <button class="btn btn-sm" onclick="event.stopPropagation();state.image.refs.splice(${i},1);renderImgRefList();updateCli()">×</button>
      </div>
    </div>`).join('');
  document.getElementById('bImgRefList').innerHTML = html;
  document.getElementById('pImgRefList').innerHTML = html;
  attachRefReorderHandlers(['bImgRefList', 'pImgRefList'], 'imgRef');
  updateStepSummaries();
}

function syncInpaintField(kind, field, val) {
  const st = state[kind];
  if (!st) return;
  if (field === 'denoise') st.denoise = Math.max(0.05, Math.min(1.0, Number(val) || 0.75));
  else if (field === 'maskGrow') st.maskGrow = Math.max(0, Math.min(128, Math.round(Number(val) || 0)));
  else if (field === 'maskFeather') st.maskFeather = Math.max(0, Math.min(128, Math.round(Number(val) || 0)));
  else if (field === 'maskInvert') st.maskInvert = !!val;
  else if (field === 'facefix') st.facefix = !!val;
  else if (field === 'diffDiffusion') st.diffDiffusion = val || 'auto';

  const px = kind === 'video' ? ['bv', 'pv'] : ['bi', 'pi'];
  px.forEach(p => {
    const syncNum = (s, v) => { const el = document.getElementById(p + s); if (el && document.activeElement !== el) el.value = String(v); };
    const syncChk = (s, v) => { const el = document.getElementById(p + s); if (el) el.checked = !!v; };
    syncNum('Denoise', st.denoise);
    syncNum('MaskGrow', st.maskGrow);
    syncNum('MaskFeather', st.maskFeather);
    syncChk('MaskInv', st.maskInvert);
    syncChk('Facefix', st.facefix);
    const ddEl = document.getElementById(p + 'DiffDiff');
    if (ddEl) ddEl.value = st.diffDiffusion || 'auto';
  });
  schedulePreview();
}

function renderInpaintDrops(kind) {
  const st = state[kind];
  if (!st) return;
  const isVid = kind === 'video';
  const cIds = isVid ? ['bVidCanvasDrop', 'pVidCanvasDrop'] : ['bImgCanvasDrop', 'pImgCanvasDrop'];
  const mIds = isVid ? ['bVidMaskDrop', 'pVidMaskDrop'] : ['bImgMaskDrop', 'pImgMaskDrop'];
  const cHtml = st.canvasUrl
    ? `${isVid && st.canvasName.match(/\.(mp4|mov|mkv|webm)$/i) ? `<video class="drop-thumb" src="${esc(st.canvasUrl)}" muted></video>` : `<img class="drop-thumb" ${thumbAttrs(st.canvasUrl, st.canvasName)} />`}<span class="drop-replace" onclick="event.stopPropagation();pickFile('${isVid ? 'vidCanvas' : 'imgCanvas'}')">更换</span><div style="display:flex;gap:6px;width:100%;justify-content:space-between;align-items:center;"><span style="font-size:12px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(st.canvasName)}</span><button type="button" class="btn btn-sm" onclick="event.stopPropagation();state['${kind}'].canvasPath='';state['${kind}'].canvasUrl='';state['${kind}'].canvasName='';renderInpaintDrops('${kind}');schedulePreview()">清除</button></div>`
    : `<div style="font-weight:600;">${isVid ? '原视频底板 (--canvas)' : '待修改底图 (--canvas)'}</div><div class="sub">${isVid ? '自动保留原视频音轨' : 'PNG / JPG'}</div>`;
  const mHtml = st.maskUrl
    ? `${st.maskName.match(/\.(mp4|mov|mkv|webm)$/i) ? `<video class="drop-thumb" src="${esc(st.maskUrl)}" muted></video>` : `<img class="drop-thumb" ${thumbAttrs(st.maskUrl, st.maskName)} />`}<span class="drop-replace" onclick="event.stopPropagation();pickFile('${isVid ? 'vidMask' : 'imgMask'}')">更换</span><div style="display:flex;gap:6px;width:100%;justify-content:space-between;align-items:center;"><span style="font-size:11.5px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(st.maskName)}</span><button type="button" class="btn btn-sm" onclick="event.stopPropagation();state['${kind}'].maskPath='';state['${kind}'].maskUrl='';state['${kind}'].maskName='';renderInpaintDrops('${kind}');schedulePreview()">清除</button></div>`
    : `<div style="font-weight:600;">黑白遮罩 (--mask)</div><div class="sub">白=重绘 · 黑=保留</div>`;
  cIds.forEach(id => { const el = document.getElementById(id); if (el) { el.innerHTML = cHtml; el.classList.toggle('filled', !!st.canvasUrl); } });
  mIds.forEach(id => { const el = document.getElementById(id); if (el) { el.innerHTML = mHtml; el.classList.toggle('filled', !!st.maskUrl); } });
}

function addRefmodFromSelect(kind, selId) {
  const sel = document.getElementById(selId);
  const name = (sel?.value || '').trim();
  if (!name) return toast('请先选择或新建 RefMod 模块');
  const list = state[kind]?.refmods || [];
  if (list.some(x => x.name === name)) return toast('该 RefMod 已挂载');
  list.push({ name, strength: 1.0, copies: 1 });
  renderRefmodLists(kind);
  schedulePreview();
}

function _normalizeRefmodItems(list) {
  if (!Array.isArray(list)) return [];
  return list.map(rm => {
    if (rm && typeof rm === 'object') {
      const parsedSt = Number(rm.strength);
      return {
        name: String(rm.name || '').trim(),
        strength: Number.isFinite(parsedSt) ? Math.max(0, Math.min(1, parsedSt)) : 1.0,
        copies: Math.max(1, Number(rm.copies) || 1)
      };
    }
    const p = _parseShotRefmodItem(rm);
    return { name: p.name, strength: p.strength, copies: 1 };
  }).filter(rm => rm.name);
}

function setGlobalRefmodStrength(kind, idx, rawVal) {
  const list = state[kind]?.refmods || [];
  if (!list[idx]) return;
  const st = Math.max(0, Math.min(1, numOr(rawVal, 1.0)));
  list[idx].strength = st;
  const map = { swap: ['bsRefmodList', 'psRefmodList'], video: ['bvRefmodList', 'pvRefmodList'], image: ['biRefmodList', 'piRefmodList'] };
  (map[kind] || []).forEach(cid => {
    const inp = document.getElementById(cid)?.querySelectorAll('.rm-str-inp')[idx];
    if (inp && document.activeElement !== inp) inp.value = String(st);
  });
  schedulePreview();
}

function renderRefmodLists(kind) {
  state[kind].refmods = _normalizeRefmodItems(state[kind]?.refmods || []);
  const list = state[kind].refmods;
  const html = list.map((rm, idx) => `
    <span class="pill active">
      <span class="mono" data-i18n-skip>${esc(rm.name)}</span>
      <input type="number" class="mono rm-str-inp" value="${rm.strength ?? 1.0}" min="0" max="1" step="0.1" title="权重强度 (0~1)" onchange="setGlobalRefmodStrength('${kind}',${idx},this.value)" />
      <span class="pill-del" onclick="state['${kind}'].refmods.splice(${idx},1);renderRefmodLists('${kind}');schedulePreview()">×</span>
    </span>`).join('');
  const map = { swap: ['bsRefmodList', 'psRefmodList'], video: ['bvRefmodList', 'pvRefmodList'], image: ['biRefmodList', 'piRefmodList'] };
  (map[kind] || []).forEach(id => { const el = document.getElementById(id); if (el) el.innerHTML = html; });
  if (kind === 'swap') renderSwapDrops();
}

function _shotBaseName(p) {
  const s = String(p || '').trim();
  const pos = Math.max(s.lastIndexOf('/'), s.lastIndexOf('\\'));
  return pos >= 0 ? s.slice(pos + 1) : s;
}

function _parseShotRefmodItem(raw) {
  const s = String(raw || '').trim();
  const idx = s.lastIndexOf(':');
  if (idx > 0 && idx > s.lastIndexOf('/') && idx > s.lastIndexOf('\\')) {
    const val = Number(s.slice(idx + 1));
    if (!Number.isNaN(val)) return { name: s.slice(0, idx), strength: Math.max(0, Math.min(1, val)) };
  }
  return { name: s, strength: 1.0 };
}

function clearShotFrame(idx, slot) {
  const sh = (state.video.shots || [])[idx];
  if (!sh) return;
  if (slot === 'first') {
    sh.first_frame = ''; sh.first_url = ''; sh.first_name = '';
  } else {
    sh.last_frame = ''; sh.last_url = ''; sh.last_name = '';
  }
  renderShotCards();
  updateStepSummaries();
  updateCli();
}

function addShotRefmod(idx, val) {
  if (!val) return;
  if (val === '__NEW__') { openRefmodModal('video'); return; }
  const sh = (state.video.shots || [])[idx];
  if (!sh) return;
  const list = Array.isArray(sh.refmod) ? [...sh.refmod] : (sh.refmod ? [String(sh.refmod)] : []);
  if (list.some(x => _parseShotRefmodItem(x).name === val)) return toast('该 RefMod 已挂载');
  list.push(val);
  sh.refmod = list;
  renderShotCards();
  updateCli();
}

function setShotRefmodStrength(idx, rmIdx, rawVal) {
  const sh = (state.video.shots || [])[idx];
  if (!sh) return;
  if (!Array.isArray(sh.refmod)) {
    sh.refmod = sh.refmod ? String(sh.refmod).split(',').map(s => s.trim()).filter(Boolean) : [];
  }
  if (sh.refmod[rmIdx] == null) return;
  const parsed = _parseShotRefmodItem(sh.refmod[rmIdx]);
  const st = Math.max(0, Math.min(1, numOr(rawVal, 1.0)));
  sh.refmod[rmIdx] = Math.abs(st - 1.0) < 1e-6 ? parsed.name : `${parsed.name}:${st}`;
  ['bVidShotsList', 'pVidShotsList'].forEach(cid => {
    const card = document.getElementById(cid)?.querySelectorAll?.('.shot-card')?.[idx];
    const inp = card?.querySelectorAll?.('.rm-str-inp')?.[rmIdx];
    if (inp && document.activeElement !== inp) inp.value = String(st);
  });
  updateCli();
}

function syncShotField(idx, field, val) {
  const sh = (state.video.shots || [])[idx];
  if (!sh) return;
  if (field === 'prompt') sh.prompt = String(val || '');
  else if (field === 'seconds') sh.seconds = Math.max(1, Number(val) || 5);
  else if (field === 'chain') sh.chain = !!val;
  ['bVidShotsList', 'pVidShotsList'].forEach(cid => {
    const card = document.getElementById(cid)?.querySelectorAll?.('.shot-card')?.[idx];
    if (!card) return;
    if (field === 'prompt') {
      const ta = card.querySelector('textarea');
      if (ta && document.activeElement !== ta) ta.value = sh.prompt;
    } else if (field === 'seconds') {
      const secInp = card.querySelector('.shot-sec-inp');
      if (secInp && document.activeElement !== secInp) secInp.value = String(sh.seconds);
    } else if (field === 'chain') {
      const chk = card.querySelector('input[type="checkbox"]');
      if (chk && !chk.disabled) chk.checked = !!sh.chain;
    }
  });
  schedulePreview();
}

function removeShotRefmod(idx, rmIdx) {
  const sh = (state.video.shots || [])[idx];
  if (!sh) return;
  if (!Array.isArray(sh.refmod)) {
    sh.refmod = sh.refmod ? String(sh.refmod).split(',').map(s => s.trim()).filter(Boolean) : [];
  }
  if (rmIdx < 0 || rmIdx >= sh.refmod.length) return;
  sh.refmod.splice(rmIdx, 1);
  renderShotCards();
  updateCli();
}

function deleteSelectedRefmod(selId) {
  const sel = document.getElementById(selId);
  const name = (sel?.value || '').trim();
  if (!name) return toast('请先在下拉框中选择要删除的 RefMod');
  deleteRefmodByName(name);
}

async function deleteRefmodByName(rawName) {
  const stem = _parseShotRefmodItem(rawName).name;
  if (!stem) return;
  if (!(await appConfirm(I18n.text(`确定从磁盘永久删除 RefMod 模块「${I18n.protect(stem)}」？删除后需要重新编译才可使用。`), { confirmText: I18n.text('删除'), danger: true }))) return;
  try {
    await apiJson('/api/refmods/' + encodeURIComponent(stem), { method: 'DELETE' });
    ['swap', 'video', 'image'].forEach(k => {
      if (state[k]?.refmods) {
        state[k].refmods = state[k].refmods.filter(x => String(x.name || '').toLowerCase() !== stem.toLowerCase());
      }
    });
    (state.video.shots || []).forEach(sh => {
      if (!sh) return;
      if (Array.isArray(sh.refmod)) {
        sh.refmod = sh.refmod.filter(x => _parseShotRefmodItem(x).name.toLowerCase() !== stem.toLowerCase());
      } else if (typeof sh.refmod === 'string' && _parseShotRefmodItem(sh.refmod).name.toLowerCase() === stem.toLowerCase()) {
        sh.refmod = [];
      }
    });
    ['swap', 'video', 'image'].forEach(k => renderRefmodLists(k));
    if (state.video.submode === 'shots') renderShotCards();
    await loadStatus();
    renderRefmodModalExisting();
    schedulePreview();
    toast(`已从磁盘删除 RefMod：${stem}`);
  } catch (err) {
    toast(err.message);
  }
}

function renderRefmodModalExisting() {
  const box = document.getElementById('rmExistingList');
  if (!box) return;
  const rms = appStatus?.models?.available_refmods || [];
  if (!rms.length) {
    box.innerHTML = '<div class="sub">暂无已编译的 RefMod 文件</div>';
    return;
  }
  box.innerHTML = rms.map(r => `
    <div class="rm-mgr-row">
      <div style="min-width:0;display:flex;align-items:center;gap:7px;">
        <span class="mono" style="font-weight:600;" data-i18n-skip>${esc(r.name)}</span>
        <span class="badge b-blue">${esc(r.concept || 'latent')}</span>
        <span class="sub mono">${r.size_mb}M${r.from_fallback ? ' · 只读' : ''}</span>
      </div>
      ${r.from_fallback ? '<span class="sub">外部只读</span>' : `<button type="button" class="btn btn-sm" style="color:var(--red);" data-refmod-delete="${esc(r.name)}">删除文件</button>`}
    </div>`).join('');
}

function renderShotCards() {
  const shots = state.video.shots || [];
  const sm = state.video.shotsMode === 'refmod' ? 'refmod' : 'frames';
  const availRms = appStatus?.models?.available_refmods || [];
  const rmOptsHtml = `<option value="">挂已有 RefMod...</option>`
    + availRms.map(r => `<option value="${esc(r.name)}" data-i18n-skip>${esc(r.name)} (${r.concept || 'latent'})</option>`).join('');

  const html = shots.map((sh, i) => {
    const hasFirst = !!(sh.first_frame || '').trim();
    const hasLast = !!(sh.last_frame || '').trim();
    const firstName = sh.first_name || _shotBaseName(sh.first_frame);
    const lastName = sh.last_name || _shotBaseName(sh.last_frame);
    const firstThumb = sh.first_url || '';
    const lastThumb = sh.last_url || '';
    const shotRms = Array.isArray(sh.refmod) ? sh.refmod : (sh.refmod ? [String(sh.refmod)] : []);

    let hdCtrl = '';
    let ftHtml = '';
    let pillsHtml = '';

    if (sm === 'refmod') {
      hdCtrl = i === 0
        ? `<span class="badge b-blue">场景打包起步</span>`
        : `<label style="font-weight:400;display:flex;align-items:center;gap:4px;cursor:pointer;"><input type="checkbox" ${sh.chain !== false ? 'checked' : ''} onchange="syncShotField(${i},'chain',this.checked)" /> 承接上一镜</label>`;
      ftHtml = `
        <div class="drop shot-refmod-build" onclick="pickFile('shotRefmod:${i}')">+ 选多张图做成 RefMod</div>
        <select class="shot-rm-sel" onchange="addShotRefmod(${i},this.value);this.value=''">${rmOptsHtml}</select>`;
      if (shotRms.length) {
        pillsHtml = `<div class="pill-row">${shotRms.map((raw, rIdx) => {
          const rm = _parseShotRefmodItem(raw);
          return `<span class="pill active"><span class="mono" data-i18n-skip>${esc(rm.name)}</span><input type="number" class="mono rm-str-inp" value="${rm.strength}" min="0" max="1" step="0.1" title="权重强度 (0~1)" onchange="setShotRefmodStrength(${i},${rIdx},this.value)" /><span class="pill-del" onclick="removeShotRefmod(${i},${rIdx})">×</span></span>`;
        }).join('')}</div>`;
      }
    } else {
      hdCtrl = i === 0
        ? `<span class="badge ${hasFirst || state.video.firstPath ? 'b-blue' : ''}">${hasFirst ? '本镜已传首帧' : (state.video.firstPath ? '用顶部首帧起步' : '文字/首帧起手')}</span>`
        : `<label style="font-weight:400;display:flex;align-items:center;gap:4px;cursor:pointer;"><input type="checkbox" ${!hasFirst && sh.chain !== false ? 'checked' : ''} ${hasFirst ? 'disabled' : ''} onchange="syncShotField(${i},'chain',this.checked)" /> ${hasFirst ? '已定本镜首帧' : '承接上一镜'}</label>`;
      const firstDrop = hasFirst
        ? `<div class="drop shot-mini-drop filled" onclick="pickFile('shotFirst:${i}')">${firstThumb ? `<img ${thumbAttrs(firstThumb, firstName)} />` : ''}<span class="shot-mini-txt"><span>首帧</span><span class="shot-mini-sep" data-i18n-skip>:</span><span class="shot-mini-name" data-i18n-skip title="${esc(firstName)}">${esc(firstName)}</span></span><button type="button" class="shot-mini-clr" onclick="event.stopPropagation();clearShotFrame(${i},'first')" title="清除">×</button></div>`
        : `<div class="drop shot-mini-drop" onclick="pickFile('shotFirst:${i}')">+ 首帧</div>`;
      const lastDrop = hasLast
        ? `<div class="drop shot-mini-drop filled" onclick="pickFile('shotLast:${i}')">${lastThumb ? `<img ${thumbAttrs(lastThumb, lastName)} />` : ''}<span class="shot-mini-txt"><span>尾帧</span><span class="shot-mini-sep" data-i18n-skip>:</span><span class="shot-mini-name" data-i18n-skip title="${esc(lastName)}">${esc(lastName)}</span></span><button type="button" class="shot-mini-clr" onclick="event.stopPropagation();clearShotFrame(${i},'last')" title="清除">×</button></div>`
        : `<div class="drop shot-mini-drop" onclick="pickFile('shotLast:${i}')">+ 尾帧</div>`;
      ftHtml = `${firstDrop}${lastDrop}`;
    }
    const prevClip = i > 0 ? shots[i - 1] : null;
    const canChainPrev = !!(sm !== 'refmod' && i > 0 && prevClip && prevClip.clip_rel);
    const clipBadge = sh.clip_rel
      ? `<span class="badge b-green" title="${esc(sh.clip_name || sh.clip_rel)}">已出片</span>`
      : '';
    const shotOpsHtml = `
      <div style="display:flex;gap:5px;align-items:center;flex-wrap:wrap;margin-top:5px;">
        <button type="button" class="btn btn-sm btn-blue" onclick="renderSingleShot(${i})">${sh.clip_rel ? '重抽本镜' : '单抽本镜'}</button>
        ${canChainPrev ? `<button type="button" class="btn btn-sm" onclick="chainPrevShotLastFrame(${i})">接上镜尾帧</button>` : ''}
        ${clipBadge}
      </div>`;

    return `
    <div class="shot-card">
      <div class="shot-card-hd">
        <span class="shot-idx"><span>镜头</span><span class="mono" data-i18n-skip>${i + 1}</span></span>
        <div style="display:flex;gap:8px;align-items:center;">
          <label style="font-weight:400;display:flex;align-items:center;gap:4px;"><input type="number" class="mono shot-sec-inp" value="${sh.seconds ?? 5}" min="1" max="30" step="0.5" style="width:54px;padding:3px 5px;" oninput="syncShotField(${i},'seconds',this.value)" />s</label>
          ${hdCtrl}
          ${shots.length > 1 ? `<button type="button" class="btn btn-sm" onclick="state.video.shots.splice(${i},1);renderShotCards();updateStepSummaries();schedulePreview()">×</button>` : ''}
        </div>
      </div>
      <textarea class="shot-prompt-ta" data-shot-idx="${i}" rows="3" title="双击输入框空白处可放大编辑" placeholder="描述第 ${i + 1} 镜画面、运镜、动作与声景...（可写 (S1) says: <d>[Chinese] 台词</d>）" oninput="syncShotField(${i},'prompt',this.value)">${esc(sh.prompt || '')}</textarea>
      <div class="shot-card-ft">${ftHtml}</div>
      ${pillsHtml}
      ${shotOpsHtml}
    </div>`;
  }).join('');
  ['bVidShotsList', 'pVidShotsList'].forEach(id => {
    const el = document.getElementById(id);
    if (el) {
      el.innerHTML = html;
      if (typeof bindRefAutocomplete === 'function') {
        el.querySelectorAll('textarea.shot-prompt-ta').forEach(ta => bindRefAutocomplete(ta));
      }
    }
  });
  const readyClips = shots.filter(sh => sh && sh.clip_path).length;
  ['bBtnConcatShots', 'pBtnConcatShots'].forEach(id => {
    const btn = document.getElementById(id);
    if (!btn) return;
    btn.classList.toggle('hidden', readyClips < 2);
    if (readyClips >= 2) btn.textContent = `拼接已出分镜 (${readyClips})`;
  });
  try { if (typeof getProductionSummary === 'function') emitAppEvent('production-change', getProductionSummary()); } catch (e) {}
}

async function chainPrevShotLastFrame(idx) {
  const prev = (state.video.shots || [])[idx - 1];
  const target = (state.video.shots || [])[idx];
  if (!target || !prev || (!prev.clip_rel && !prev.clip_path)) return toast('上一镜尚未单独成片，无法提取尾帧');
  try {
    toast(`正在提取第 ${idx} 镜尾帧...`);
    const prevRel = prev.clip_rel || prev.clip_name || '';
    const res = await apiJson('/api/extract-last-frame', {
      method: 'POST',
      body: JSON.stringify({
        kind: 'video',
        rel: _bucketRel('video', prevRel),
        name: prev.clip_name || prevRel,
        path: prev.clip_path || '',
      }),
    });
    target.first_frame = res.path;
    target.first_url = res.url;
    target.first_name = res.name;
    renderShotCards();
    schedulePreview(true);
    toast(`已提取第 ${idx} 镜尾帧并设为第 ${idx + 1} 镜首帧`);
  } catch (err) {
    toast(err.message);
  }
}

async function renderSingleShot(idx) {
  const sh = (state.video.shots || [])[idx];
  if (!sh) return;
  const sm = state.video.shotsMode === 'refmod' ? 'refmod' : 'frames';
  const fPath = String(sh.first_frame || (idx === 0 ? state.video.firstPath : '') || '').trim();
  const lPath = String(sh.last_frame || '').trim();
  const shotRms = Array.isArray(sh.refmod) ? sh.refmod : (sh.refmod ? [String(sh.refmod)] : []);
  if (!(sh.prompt || '').trim() && !fPath && !lPath && !shotRms.length) {
    return toast(`请先填写第 ${idx + 1} 镜的提示词或上传首尾帧`);
  }
  const prevSub = state.video.submode;
  const basePayload = buildTaskPayload(true);
  let targetSub = 'standard';
  if (sm !== 'refmod' && (fPath || lPath)) targetSub = 'fl2va';
  const mergedRefmods = sm === 'refmod'
    ? _normalizeRefmodItems([...(basePayload.refmods || []), ...shotRms])
    : [];
  const shotPayload = {
    ...basePayload,
    video_submode: targetSub,
    prompt: String(sh.prompt || '').trim(),
    seconds: Number(sh.seconds) || 5,
    first_frame: targetSub === 'fl2va' ? fPath : '',
    last_frame: targetSub === 'fl2va' ? lPath : '',
    ref_image: (targetSub === 'standard' && fPath) ? fPath : '',
    refmods: mergedRefmods,
    shots: [],
    shots_split_export: false,
    batch_count: 1,
    checkpoint: (basePayload.checkpoint && basePayload.checkpoint !== 'auto') ? basePayload.checkpoint : 'auto',
    lora: sh.lora || basePayload.lora,
    sampler: sh.sampler || basePayload.sampler,
    steps: (sh.steps != null && String(sh.steps).trim() !== '') ? Math.round(Number(sh.steps)) : basePayload.steps,
    cfg: (sh.cfg != null && String(sh.cfg).trim() !== '') ? Number(sh.cfg) : basePayload.cfg,
    knots: sh.knots || basePayload.knots,
    shift: sh.shift || basePayload.shift,
    seed: (sh.seed != null && String(sh.seed).trim() !== '') ? Math.round(Number(sh.seed)) : basePayload.seed,
    prompt_neg: sh.prompt_neg || basePayload.prompt_neg,
    out_name: basePayload.out_name ? `${basePayload.out_name}_shot${idx + 1}` : '',
  };
  if (targetSub === 'fl2va' && shotPayload.checkpoint.toLowerCase().includes('ref2v')) {
    shotPayload.checkpoint = 'auto';
  }
  try {
    const pre = await apiJson('/api/preview-cmd', {
      method: 'POST',
      body: JSON.stringify({ task: 'video', mode, fresh: true, params: shotPayload }),
    });
    if (pre.has_errors) {
      renderConflictsAndVram(pre);
      return toast(pre.conflicts?.find(c => c.severity === 'error')?.message || '单镜参数存在冲突');
    }
    const wasBusy = !!(queueSnap?.active || appStatus?.task?.running || (!queueSnap?.paused && (queueSnap?.pending_count || 0) > 0));
    pendingSingleShotIdx = idx;
    const res = await apiJson('/api/generate/video', { method: 'POST', body: JSON.stringify(shotPayload) });
    if (res?.queue) applyQueueSnapshot(res.queue);
    if (!sseSource) startTaskWatch(wasBusy);
    toast(`已加入单镜渲染：镜头 ${idx + 1}`);
  } catch (err) {
    pendingSingleShotIdx = -1;
    toast(err.message);
  }
  state.video.submode = prevSub;
}

async function concatRenderedShots() {
  const ready = (state.video.shots || []).filter(sh => sh && sh.clip_path);
  if (ready.length < 2) return toast('至少需要 2 个已单独出片的镜头才能拼接');
  try {
    toast(`正在拼接 ${ready.length} 个分镜视频...`);
    const res = await apiJson('/api/storyboard/concat', {
      method: 'POST',
      body: JSON.stringify({
        clips: ready.map(sh => sh.clip_path),
        out_name: state.video.outName ? `${state.video.outName}_concat` : '',
        out_dir: state.video.outDir || '',
      }),
    });
    await refreshGallerySafe();
    const found = _matchGalleryResult('video', res.rel || res.output_rel || res.name, res.name, res.path)
      || Object.assign({ kind: 'video', meta: {} }, res);
    if (found) {
      activeStageItem = found;
      renderActiveStage();
      renderGallery();
    }
    toast(`已拼接 ${res.clip_count || ready.length} 个分镜：${res.name || ''}`);
  } catch (err) {
    toast(err.message);
  }
}

function addShotCard() {
  state.video.shots.push({ prompt: '', seconds: 5, chain: true });
  renderShotCards();
  updateStepSummaries();
  schedulePreview();
}

function prepareShortDramaBoard() {
  if (task !== 'video') setTask('video');
  if (mode !== 'pro') setMode('pro', true);
  if (state.video.submode !== 'shots') setVidSubmode('shots');
  if (!Array.isArray(state.video.shots) || !state.video.shots.length) {
    addShotCard();
  } else {
    renderShotCards();
    updateStepSummaries();
    schedulePreview();
  }
  var flow = document.getElementById('flow');
  if (flow && typeof flow.scrollIntoView === 'function') {
    try { flow.scrollIntoView({ behavior: 'smooth', block: 'start' }); }
    catch (e) { try { flow.scrollIntoView(); } catch (e2) {} }
  }
  emitAppEvent('production-change', getProductionSummary());
  return getProductionSummary();
}

function workbenchAddShot() {
  if (task !== 'video' || state.video.submode !== 'shots') return prepareShortDramaBoard();
  addShotCard();
  return getProductionSummary();
}

function importShotsJsonDialog() {
  const cur = JSON.stringify(state.video.shots || [], null, 2);
  const raw = prompt(I18n.text('粘贴 --shots JSON 数组（或 {"shots":[...]}）：'), cur);
  if (!raw) return;
  try {
    const parsed = JSON.parse(raw);
    const arr = Array.isArray(parsed) ? parsed : (Array.isArray(parsed?.shots) ? parsed.shots : null);
    if (!arr || !arr.length) throw new Error('JSON 须为非空 shots 数组');
    state.video.shots = arr.map(s => ({
      ...s,
      prompt: String(s?.prompt || ''),
      seconds: Number(s?.seconds) || 5,
      chain: s?.chain !== false,
    }));
    const hasRm = state.video.shots.some(s => (Array.isArray(s.refmod) && s.refmod.length) || (typeof s.refmod === 'string' && s.refmod.trim()));
    setShotsMode(hasRm ? 'refmod' : 'frames', { silent: true });
    updateStepSummaries();
    schedulePreview();
    toast(`已导入 ${arr.length} 个分镜`);
  } catch (err) { toast('JSON 解析失败：' + err.message); }
}

function openRefmodModal(defaultKind, opts = {}) {
  const hasTarget = opts && opts.shotIdx != null && !Number.isNaN(Number(opts.shotIdx));
  const shotIdx = hasTarget ? Number(opts.shotIdx) : -1;
  pendingShotRefmodAttach = hasTarget ? { shotIdx, expectedName: '' } : null;
  refmodDraftRefs = Array.isArray(opts?.prefillRefs) ? [...opts.prefillRefs] : [];
  const defaultName = hasTarget ? `shot_${shotIdx + 1}_${String(Math.floor(Date.now() / 1000)).slice(-4)}` : '';
  document.getElementById('rmName').value = opts?.defaultName || defaultName;
  document.getElementById('rmDesc').value = '';
  document.getElementById('rmConcept').value = defaultKind === 'swap' ? 'character' : 'scene';
  const noteEl = document.getElementById('rmAutoTargetNote');
  if (noteEl) {
    noteEl.classList.toggle('hidden', !hasTarget);
    if (hasTarget) noteEl.textContent = `编译完成后将自动挂入：镜头 ${shotIdx + 1}`;
  }
  renderRefmodDraftList();
  renderRefmodModalExisting();
  openModal('refmodModal');
}

function renderRefmodDraftList() {
  const box = document.getElementById('rmSrcList');
  if (!box) return;
  const len = refmodDraftRefs.length;
  box.innerHTML = refmodDraftRefs.map((it, idx) => `
    <div class="ref-chip" draggable="true" data-ref-group="refmodDraft" data-ref-idx="${idx}" title="可拖动调整参考顺序">
      <div style="display:flex;align-items:center;gap:8px;min-width:0;">
        <span class="ref-drag-handle" data-i18n-skip>⋮⋮</span>
        ${it.url && it.media_type === 'image' ? `<img ${thumbAttrs(it.url, it.name)} />` : `<span class="badge b-blue">${esc(it.media_type || 'file')}</span>`}
        <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" data-i18n-skip>${esc(it.name)}</span>
      </div>
      <div style="display:flex;align-items:center;gap:4px;flex-shrink:0;">
        ${_refChipOrdHtml('refmodDraft', idx, len)}
        <button type="button" class="btn btn-sm" onclick="event.stopPropagation();refmodDraftRefs.splice(${idx},1);renderRefmodDraftList()">×</button>
      </div>
    </div>`).join('') || '<div class="sub">尚未选择参考素材（支持图片、视频或音频）</div>';
  attachRefReorderHandlers(['rmSrcList'], 'refmodDraft');
}

async function submitBuildRefmod() {
  const name = document.getElementById('rmName').value.trim();
  if (!name) return toast('请填写模块名称');
  if (!refmodDraftRefs.length) return toast('请先选择至少 1 个参考素材');
  if (pendingShotRefmodAttach) pendingShotRefmodAttach.expectedName = name;
  try {
    await apiJson('/api/refmod', {
      method: 'POST',
      body: JSON.stringify({
        name,
        ref_items: refmodDraftRefs.map(x => x.path),
        concept: document.getElementById('rmConcept').value,
        retention: document.getElementById('rmRetention').value,
        dtype: document.getElementById('rmDtype').value,
        ref_size_mode: document.getElementById('rmSizeMode')?.value || '1mp',
        description: document.getElementById('rmDesc').value.trim(),
      })
    });
    closeModal('refmodModal');
    startTaskWatch();
    toast('开始编译 RefMod：' + name);
  } catch (err) {
    pendingShotRefmodAttach = null;
    toast(err.message);
  }
}

/* ================= AI PROMPT ASSISTANTS ================= */
async function aiAnalyzeSwap(kind, btn) {
  const origTxt = btn ? I18n.sourceText(btn) : '';
  if (btn) { btn.disabled = true; btn.textContent = '识别中...'; }
  try {
    const body = kind === 'role' ? { role_image: state.swap.rolePath } : { guide_video: state.swap.vidPath };
    if (kind === 'role' && !state.swap.rolePath) throw new Error('请先上传角色参考图');
    if (kind === 'video' && !state.swap.vidPath) throw new Error('请先上传原动作视频');
    const res = await apiJson('/api/analyze-media', { method: 'POST', body: JSON.stringify(body) });
    if (kind === 'role') {
      syncSwapField('role', res.role_desc || '');
      if (res.char_type) setSwapCharType(res.char_type);
      syncSwapField('turn', !!res.is_turnaround);
      toast(res.crop_warning || 'AI 已识别角色外观');
    } else {
      syncSwapField('target', res.target_desc || '');
      document.getElementById('bSwapShotNote').textContent = res.shot_note || '';
      const pSn = document.getElementById('pSwapShotNote');
      if (pSn) pSn.textContent = res.shot_note || '';
      toast(res.shot_note || 'AI 已分析原视频主体');
    }
  } catch (err) {
    toast(err.message);
  } finally {
    if (btn) { btn.disabled = false; btn.textContent = origTxt; }
  }
}

async function aiPolishSwap(btn) {
  const isEdit = state.swap.engine === 'viggle_edit';
  const raw = isEdit ? (state.swap.customPrompt || '') : (state.swap.customPrompt || state.swap.roleDesc || '');
  if (!raw.trim()) return toast(isEdit ? '请输入视频编辑指令' : '请先输入或识别新角色特征');
  const orig = I18n.sourceText(btn);
  btn.disabled = true; btn.textContent = '扩写中...';
  try {
    const res = await apiJson('/api/polish-prompt', {
      method: 'POST',
      body: JSON.stringify({
        mode: isEdit ? 'viggle_edit' : 'swap',
        raw_text: raw,
        target_desc: state.swap.target,
        char_type: state.swap.charType,
        prompt_style: document.getElementById('pSwapStyle').value,
        is_turnaround: state.swap.isTurnaround,
        keep_bg: document.getElementById('psKeepBg').checked,
        blur_mode: (isEdit && mode !== 'pro') ? 'none' : (state.swap.blurMode || 'none'),
        extra_ref_count: state.swap.extraRefs.length,
        extra_ref_roles: resolveSwapExtraRoles(),
        swap_scene_note: String(state.swap.sceneNote || ''),
        // 后端 H3 路由期望 image_count / has_ref_image / frame_role（B-11 契约）。
        image_count: state.swap.extraRefs.length + (state.swap.rolePath ? 1 : 0),
        has_ref_image: !!state.swap.rolePath,
        seconds: Number(state.swap.vidMeta?.duration || 5.0)
      })
    });
    syncSwapField('customPrompt', res.prompt);
    captureDraftPrompt('swap', res.prompt);
    if (res.h3_validation && res.h3_validation.ok === false) {
      toast('AI 已生成换人提示词，但 H3 格式校验未完全通过，请检查六段结构');
    } else {
      toast(isEdit ? 'AI 已生成完整视频编辑指令' : 'AI 已生成完整换人提示词');
    }
  } catch (err) { toast(err.message); }
  finally { btn.disabled = false; btn.textContent = orig; }
}

async function aiWatchSwapPrompt(btn) {
  if ((state.swap.engine || 'ref2va') === 'viggle_edit') {
    toast('Viggle 编辑模式无需使用换人看片写词，请改用『AI 写词 / 扩写』');
    return;
  }
  if (!state.swap.rolePath) { toast('请先上传目标角色参考图'); return; }
  if (!state.swap.vidPath) { toast('请先上传原动作视频'); return; }
  const btnEl = btn || document.getElementById(mode === 'pro' ? 'psWatchPromptBtn' : 'bSwapWatchPromptBtn');
  const orig = btnEl ? (typeof I18n !== 'undefined' && typeof I18n.sourceText === 'function' ? I18n.sourceText(btnEl) : btnEl.textContent) : '';
  if (btnEl) { btnEl.disabled = true; btnEl.textContent = '看片写词中...'; }
  try {
    const promptStyle = mode === 'pro'
      ? (document.getElementById('pSwapStyle')?.value || 'h3_6section')
      : 'h3_6section';
    const keepBgEl = document.getElementById('psKeepBg');
    const keepBg = mode === 'pro' && keepBgEl ? !!keepBgEl.checked : true;
    const audioMode = document.getElementById('psAudio')?.value || 'auto';
    const seconds = state.swap.durMode === 'preview_5s' ? 5.0 : Number(state.swap.vidMeta?.duration || 0);
    const res = await apiJson('/api/swap/watch-prompt', {
      method: 'POST',
      body: JSON.stringify({
        role_image: state.swap.rolePath,
        guide_video: state.swap.vidPath,
        extra_images: (state.swap.extraRefs || []).map(x => x.path),
        extra_ref_roles: resolveSwapExtraRoles(),
        swap_scene_note: String(state.swap.sceneNote || ''),
        prompt_style: promptStyle,
        swap_engine: state.swap.engine || 'ref2va',
        keep_bg: keepBg,
        keep_audio: audioMode !== 'mute',
        blur_mode: state.swap.blurMode || 'none',
        seconds,
        notes: state.swap.target || ''
      })
    });
    const meta = res.meta || {};
    if (meta.char_type) setSwapCharType(meta.char_type);
    if (typeof meta.is_turnaround === 'boolean') syncSwapField('turn', meta.is_turnaround);
    if (meta.target_desc) syncSwapField('target', meta.target_desc);
    syncSwapField('customPrompt', res.prompt || '');
    captureDraftPrompt('swap', res.prompt || '');
    const warnCnt = Array.isArray(res.lint_warnings) ? res.lint_warnings.length : 0;
    const warnSuffix = warnCnt ? `（${warnCnt} 条提示词密度建议）` : '';
    if (mode !== 'pro') {
      setMode('pro');
      expandStep('ps-2');
      toast(`AI 看片写词已生成提示词，已切至专家模式展示完整指令${warnSuffix}`);
    } else {
      toast(`AI 看片写词已生成换人提示词${warnSuffix}`);
    }
  } catch (err) {
    toast(err.message);
  } finally {
    if (btnEl) { btnEl.disabled = false; btnEl.textContent = orig; }
  }
}

function triggerStoryboardDetectCuts() {
  pickFile('vidDetectCuts');
}

async function applyDetectedCutsFromVideo(videoPath) {
  if (!videoPath) return null;
  try {
    const res = await detectVideoCuts(videoPath);
    const segs = res.segments;
    if (!segs.length) {
      toast('未检测到有效分段');
      return { ...res, applied: false };
    }
    state.video.shots = segs.map((seg, idx) => ({
      prompt: '',
      seconds: Math.max(1, Number(seg.duration) || 5),
      frames: Number(seg.target_frames) || undefined,
      chain: idx > 0
    }));
    setVidSubmode('shots');
    renderShotCards();
    updateStepSummaries();
    schedulePreview();
    const cutsCnt = res.cuts.length;
    toast(`已识别 ${cutsCnt} 个切点，拆分为 ${segs.length} 个分镜`);
    return { ...res, applied: true };
  } catch (err) {
    toast(err.message);
    return null;
  }
}

async function detectSwapGuideCuts() {
  if (!state.swap.vidPath) { toast('请先上传原动作视频'); return null; }
  const btns = ['bSwapDetectCutsBtn', 'pSwapDetectCutsBtn'].map(id => document.getElementById(id)).filter(Boolean);
  const orig = btns.map(b => (typeof I18n !== 'undefined' && typeof I18n.sourceText === 'function' ? I18n.sourceText(b) : b.textContent));
  btns.forEach(b => { b.disabled = true; b.textContent = '检测中...'; });
  try {
    const res = await detectVideoCuts(state.swap.vidPath);
    const cuts = res.cuts;
    const segs = res.segments;
    const note = cuts.length
      ? `检测到 ${cuts.length} 处硬切 (${cuts.map(c => `${c}s`).join(', ')})，共 ${segs.length} 段`
      : `未检测到硬切 · 单镜连续 (${res.duration || 0}s)`;
    const bSn = document.getElementById('bSwapShotNote');
    const pSn = document.getElementById('pSwapShotNote');
    if (bSn) bSn.textContent = note;
    if (pSn) pSn.textContent = note;
    toast(note);
    return res;
  } catch (err) {
    toast(err.message);
    return null;
  } finally {
    btns.forEach((b, idx) => { b.disabled = false; b.textContent = orig[idx]; });
  }
}

async function aiVideoPrompt(btn, opts = {}) {
  const btnEl = btn || [...document.querySelectorAll('button[onclick*="aiVideoPrompt"]')].find(b => b.offsetParent !== null) || null;
  const orig = btnEl ? I18n.sourceText(btnEl) : '';
  if (btnEl) { btnEl.disabled = true; btnEl.textContent = '生成中...'; }
  try {
    let imgs = [], otherRefs = [], frameRole = '';
    if (state.video.submode === 'multiref') {
      imgs = state.video.multiItems.filter(x => x.media_type === 'image').map(x => x.path);
      let v = 0, a = 0;
      state.video.multiItems.forEach(x => { if (x.media_type === 'video') otherRefs.push(`<Video ${++v}>`); if (x.media_type === 'audio') otherRefs.push(`<Audio ${++a}>`); });
    } else if (state.video.submode === 'fl2va') {
      if (state.video.firstPath) imgs.push(state.video.firstPath);
      if (state.video.lastPath) imgs.push(state.video.lastPath);
      if (imgs.length === 1) frameRole = state.video.firstPath ? 'first' : 'last';
    } else if (state.video.singlePath) {
      imgs = [state.video.singlePath];
    }

    const rawPrompt = state.video.prompt || '';
    const targetSec = Number(state.video.seconds || 5);
    const vidRefsCount = state.video.submode === 'multiref'
      ? state.video.multiItems.filter(x => x.media_type === 'video').length
      : 0;
    let windowBeats = Math.max(0, Number(opts.forceBeats || 0)) || 1;
    if (windowBeats <= 1) {
      if (rawPrompt.includes('||')) {
        windowBeats = Math.max(1, rawPrompt.split('||').map(s => s.trim()).filter(Boolean).length);
      } else if (mode === 'pro' && document.getElementById('pvWinMode')?.value === 'manual') {
        const totalF = secToFrames(targetSec);
        const wf = Number(document.getElementById('pvWinF')?.value || 141);
        const wo = Number(document.getElementById('pvWinO')?.value || 39);
        if (totalF > wf) {
          windowBeats = 1 + Math.ceil((totalF - wf) / Math.max(17, wf - wo));
        }
      } else if (targetSec > 22 && !['inpaint', 'shots'].includes(state.video.submode) && vidRefsCount < 2) {
        const totalF = secToFrames(targetSec);
        windowBeats = Math.max(2, 1 + Math.ceil(Math.max(0, totalF - 209) / 170));
      }
    }

    let res;
    if (imgs.length > 0) {
      res = await apiJson('/api/ai-write-prompt', {
        method: 'POST',
        body: JSON.stringify({
          mode: state.video.submode === 'multiref' ? 'video_multiref' : (state.video.submode === 'fl2va' ? 'video_fl2va' : 'video_standard'),
          images: imgs, frame_role: frameRole, other_refs: otherRefs, user_text: rawPrompt,
          seconds: targetSec, window_beats: windowBeats
        })
      });
    } else {
      res = await apiJson('/api/polish-prompt', {
        method: 'POST',
        body: JSON.stringify({
          mode: state.video.submode === 'multiref' ? 'video_multiref' : 'video_base',
          raw_text: rawPrompt, seconds: targetSec, window_beats: windowBeats
        })
      });
    }
    syncVidField('prompt', res.prompt);
    captureDraftPrompt('video', res.prompt);
    const outBeats = Number(res.window_beats || 1);
    if (outBeats >= 2 && document.getElementById('pvWinMode')?.value === 'off') {
      document.getElementById('pvWinMode').value = 'auto';
      schedulePreview(true);
    }
    aiVidPromptFailed = false;
    if (res.h3_validation && res.h3_validation.ok === false) {
      toast('AI 提示词已写入，但 H3 格式校验未完全通过，请检查分段或首行对齐');
    } else {
      toast(outBeats >= 2
        ? `AI 已按 ${outBeats} 段 || 分窗写入提示词`
        : `AI 提示词已写入（${targetSec}s 单次直出节奏）`);
    }
  } catch (err) {
    aiVidPromptFailed = true;
    toast(err.message);
  }
  finally { if (btnEl) { btnEl.disabled = false; btnEl.textContent = orig; } }
}

async function aiImagePrompt(btn) {
  const orig = I18n.sourceText(btn);
  btn.disabled = true; btn.textContent = '生成中...';
  try {
    const submode = state.image.submode || 'standard';
    const facefix = !!state.image.facefix;
    const aspect = state.image.aspect || '';
    const uiLanguage = (typeof I18n !== 'undefined' && I18n.language) || document.documentElement?.lang || 'zh-CN';
    let res;
    if (state.image.refs.length > 0) {
      res = await apiJson('/api/ai-write-prompt', {
        method: 'POST',
        body: JSON.stringify({
          mode: 'image',
          images: state.image.refs.map(x => x.path),
          user_text: state.image.prompt,
          image_submode: submode,
          facefix,
          aspect,
          language: uiLanguage
        })
      });
    } else {
      res = await apiJson('/api/polish-prompt', {
        method: 'POST',
        body: JSON.stringify({
          mode: 'image',
          raw_text: state.image.prompt,
          image_submode: submode,
          facefix,
          aspect,
          language: uiLanguage
        })
      });
    }
    syncImgField('prompt', res.prompt);
    captureDraftPrompt('image', res.prompt);
    toast('AI 摄影提示词已写入');
  } catch (err) { toast(err.message); }
  finally { btn.disabled = false; btn.textContent = orig; }
}

function insertCutSymbol() {
  syncVidField('prompt', (state.video.prompt ? state.video.prompt.trimEnd() + '\n|| ' : '第一段画面描述...\n|| 第二段画面描述...'));
}

/* ===== v0.5.3 PR #54: video dialogue helper / format hint / speaker highlight ===== */
const DIALOGUE_HL_KEY = 'tela.ui.dialogueHighlight.v1';
function isDialogueHighlightOn() {
  try { const v = localStorage.getItem(DIALOGUE_HL_KEY); return v !== '0'; } catch { return true; }
}
function setDialogueHighlight(_kind, on) {
  try { localStorage.setItem(DIALOGUE_HL_KEY, on ? '1' : '0'); } catch {}
  ['bVidHlToggle', 'pVidHlToggle'].forEach(id => { const el = document.getElementById(id); if (el) el.checked = !!on; });
  updateDialogueUi();
}
function insertDialogueTemplate(targetId) {
  const tpl = '(S1) says: <d>[Chinese] 在这里写一句短台词</d>';
  const cur = String(state.video.prompt || document.getElementById(targetId)?.value || '').trimEnd();
  const next = cur ? (cur + '\n' + tpl) : tpl;
  syncVidField('prompt', next);
  const ta = document.getElementById(targetId) || document.getElementById('pVidPrompt');
  if (ta) {
    try { ta.focus(); ta.setSelectionRange(next.length, next.length); } catch {}
    ta.scrollTop = ta.scrollHeight;
  }
  updateDialogueUi();
  schedulePreview();
}
function _renderDialogueHighlight(text) {
  let html = esc(text);
  html = html.replace(/\((S(\d+))\)\s*says:/g, (_m, tag, n) => {
    const cls = `dlg-s${((Math.max(1, Number(n)) - 1) % 4) + 1}`;
    return `<span class="${cls}">(${tag})</span> says:`;
  }).replace(/&lt;d&gt;([\s\S]*?)&lt;\/d&gt;/g, (_m, body) => `<span class="dlg-body">&lt;d&gt;${body}&lt;/d&gt;</span>`);
  return html + '\n';
}
function _syncDialogueOverlay(ta, hlId) {
  if (!ta) return;
  const hl = document.getElementById(hlId);
  if (!hl) return;
  const show = isDialogueHighlightOn();
  if (!show) { hl.innerHTML = ''; hl.classList.add('hidden'); return; }
  hl.classList.remove('hidden');
  const cs = getComputedStyle(ta);
  hl.style.fontFamily = cs.fontFamily; hl.style.fontSize = cs.fontSize; hl.style.lineHeight = cs.lineHeight;
  hl.style.letterSpacing = cs.letterSpacing; hl.style.padding = cs.padding; hl.style.borderWidth = cs.borderWidth;
  hl.style.borderStyle = 'solid'; hl.style.boxSizing = cs.boxSizing;
  hl.innerHTML = _renderDialogueHighlight(ta.value || '');
  hl.scrollTop = ta.scrollTop;
}
function updateDialogueUi() {
  if (typeof document === 'undefined') return;
  const raw = String(state.video.prompt || document.getElementById('pVidPrompt')?.value || '');
  const text = raw.trim();
  const openD = (text.match(/<d>/g) || []).length;
  const closeD = (text.match(/<\/d>/g) || []).length;
  const dlgCount = (text.match(/<d>[\s\S]*?<\/d>/g) || []).length;
  const audioMode = String(state.video.audioMode || 'generate');
  let hint = '', cls = 'dlg-ok';
  if (!text) { hint = ''; cls = ''; }
  else if (openD !== closeD) { hint = '台词标签 <d> 未闭合，请检查成对闭合'; cls = 'dlg-err'; }
  else if (dlgCount === 0 && audioMode === 'generate') { hint = '未检测到台词：可点「+ 台词」插入 (S1) says: <d>[Chinese] …</d>；纯音乐/无对白可忽略'; cls = 'dlg-warn'; }
  else if (dlgCount > 0) {
    const overLen = (text.match(/<d>[\s\S]*?<\/d>/g) || []).some(s => s.length > 140);
    if (overLen) { hint = `已检测到 ${dlgCount} 句台词；单句偏长，建议精炼为短句`; cls = 'dlg-warn'; }
    else { hint = `已检测到 ${dlgCount} 句台词（一句一镜、单镜单说话人）`; cls = 'dlg-ok'; }
  } else { hint = '当前为非生成音轨模式，台词仅作画面参考'; cls = 'dlg-ok'; }
  ['bVidDlgHint', 'pVidDlgHint'].forEach(id => {
    const el = document.getElementById(id);
    if (!el) return;
    el.textContent = hint;
    el.className = 'field-hint dlg-hint' + (cls ? ' ' + cls : '') + (hint ? '' : ' hidden');
  });
  const hlOn = isDialogueHighlightOn();
  ['bVidHlToggle', 'pVidHlToggle'].forEach(id => { const el = document.getElementById(id); if (el) el.checked = hlOn; });
  _syncDialogueOverlay(document.getElementById('bVidPrompt'), 'bVidPromptHl');
  _syncDialogueOverlay(document.getElementById('pVidPrompt'), 'pVidPromptHl');
}
function initDialogueAssist() {
  ['bVidPrompt', 'pVidPrompt'].forEach(id => {
    const ta = document.getElementById(id);
    if (!ta || ta._dlgBound) return;
    ta._dlgBound = true;
    ta.addEventListener('scroll', () => {
      const hl = document.getElementById(id + 'Hl');
      if (hl) hl.scrollTop = ta.scrollTop;
    });
  });
  updateDialogueUi();
}
function fillVidTemplate() {
  const sub = state.video.submode || 'standard';
  if (sub === 'inpaint') {
    syncVidField('prompt', 'Restore clean, seamless details inside the masked region while matching the surrounding motion, lighting, camera grain, and background of the source video.');
    return;
  }
  if (sub === 'multiref') {
    const items = Array.isArray(state.video.multiItems) ? state.video.multiItems : [];
    const picN = Math.max(1, items.filter(x => x.media_type === 'image').length);
    const vidN = items.filter(x => x.media_type === 'video').length;
    const audN = items.filter(x => x.media_type === 'audio').length;
    const subDefs = Array.from({ length: picN }, (_, i) => `<Subject ${i + 1}> is the character or visual element from <Picture ${i + 1}>, wearing consistent garments and keeping exact details.`);
    for (let j = 1; j <= vidN; j++) subDefs.push(`<Video ${j}> supplies camera motion and choreography reference.`);
    for (let k = 1; k <= audN; k++) subDefs.push(`<Audio ${k}> supplies synchronized audio guidance.`);
    const retLines = Array.from({ length: picN }, (_, i) => `<Subject ${i + 1}> (appears in [Shot 1]): fully_preserved - appearance, proportions, and clothing from <Picture ${i + 1}>.`);
    const leadSubs = Array.from({ length: picN }, (_, i) => `<Subject ${i + 1}>`).join(' and ');
    syncVidField('prompt', [
      'subject_definitions:',
      ...subDefs,
      '',
      'summary:',
      `[reference generation] A multi-reference scene featuring ${leadSubs} in cohesive lighting and cinematic framing.`,
      '',
      'retention_analysis:',
      ...retLines,
      '',
      'detailed_description:',
      `[Shot 1] Medium cinematic tracking shot framing ${leadSubs} performing continuous natural action with consistent spatial layout and authentic textures.`,
      '',
      'overall_soundscape:',
      'Natural ambient environment sounds and crisp physical foley matching the action.',
      '',
      'non_diegetic_music:',
      'N/A'
    ].join('\n'));
    return;
  }
  const baseBody = 'integrated_multimodal_description:\n[Shot 1] Medium cinematic tracking shot, ... (S1) says: <d>[Chinese] 在这里写一句短台词</d>\n\noverall_soundscape:\nNatural ambient environment sounds and crisp physical foley.\n\nnon_diegetic_music:\nN/A';
  if (sub === 'fl2va') {
    const sec = Number(state.video.seconds || 5);
    const eff = ((typeof secToFrames === 'function' ? secToFrames(sec) : Math.max(22, Math.round(sec * 24))) / 24).toFixed(2);
    const hasFirst = !!state.video.firstPath;
    const hasLast = !!state.video.lastPath;
    let align = `How the reference pictures align with the target video — Picture 1 (from Shot 1) aligns with the 0.00-second mark of the target video; Picture 2 (from Shot 1) aligns with the ${eff}-second mark of the target video.`;
    if (hasFirst && !hasLast) {
      align = 'For the target video, at 0.00 seconds into the target video, <Picture 1> (from [Shot 1]) is fully referenced.';
    } else if (!hasFirst && hasLast) {
      align = `How the reference pictures align with the target video — <Picture 1> (from [Shot 1]) aligns with the ${eff}-second mark of the target video.`;
    }
    syncVidField('prompt', `${align}\n\n${baseBody}`);
    return;
  }
  if (sub === 'standard' && state.video.singlePath) {
    syncVidField('prompt', `For the target video, at 0.00 seconds into the target video, <Picture 1> (from [Shot 1]) is fully referenced.\n\n${baseBody}`);
    return;
  }
  syncVidField('prompt', baseBody);
}
function fillImgTemplate() {
  const sub = state.image.submode || 'standard';
  const refsN = Array.isArray(state.image.refs) ? Math.min(9, state.image.refs.length) : 0;
  if (sub === 'inpaint' && state.image.facefix) {
    syncImgField('prompt', 'Restore sharp natural facial features, clear eyes, and authentic skin pores inside the masked area, seamlessly matching the surrounding skin tone, directional lighting, and subtle film grain.');
    return;
  }
  if (sub === 'inpaint') {
    const msg = refsN > 0
      ? 'Seamlessly blend the clothing and surface details from <Picture 1> into the masked area, matching the surrounding perspective, ambient lighting, shadows, and natural film grain.'
      : 'Restore crisp, seamless visual details inside the masked area so the new surface matches surrounding perspective, directional lighting, color grading, and natural texture.';
    syncImgField('prompt', msg);
    return;
  }
  if (refsN >= 2) {
    const picTags = Array.from({ length: refsN }, (_, i) => `<Picture ${i + 1}>`).join(' and ');
    syncImgField('prompt', `Front three-quarter medium shot combining ${picTags} in one unified still photograph, preserving each subject's exact identity, garment fabrics, and proportions, lit by soft directional window light with shallow depth of field and crisp natural skin texture.`);
    return;
  }
  if (refsN === 1) {
    syncImgField('prompt', 'Front three-quarter medium close-up editorial portrait of the character from <Picture 1>, keeping exact facial structure, hairstyle, and outfit fabric weave, illuminated by soft natural side window light against an uncluttered neutral backdrop, captured on a 50mm lens f/1.8 with subtle fine film grain.');
    return;
  }
  syncImgField('prompt', 'Front three-quarter medium close-up studio editorial portrait, shot on 50mm lens f/1.8, soft natural window side lighting illuminating crisp woven wool fabric and authentic skin texture, calm uncluttered warm gray backdrop, subtle fine film grain.');
}
function fillSwapTemplate() {
  if ((state.swap.engine || 'ref2va') === 'viggle_edit') {
    syncSwapField('customPrompt', 'Remove the background pedestrians in <Video 1> while preserving the camera motion, street lighting, and main subject unchanged.');
    return;
  }
  const style = document.getElementById('pSwapStyle')?.value || 'concise';
  const targetRaw = (state.swap.target || '').trim();
  const target = targetRaw ? `the ${targetRaw}` : 'the main person';
  const roleRaw = (state.swap.roleDesc || '').trim();
  const role = roleRaw || 'the character';
  const subjectLead = roleRaw ? `the character (${roleRaw})` : 'the character';
  const extraN = Array.isArray(state.swap.extraRefs) ? Math.min(6, state.swap.extraRefs.length) : 0;
  const extraList = Array.from({ length: extraN }, (_, i) => `<Picture ${i + 2}>`).join(', ');
  const keepBg = document.getElementById('psKeepBg') ? !!document.getElementById('psKeepBg').checked : true;
  const keepAudio = (document.getElementById('psAudio')?.value || 'auto') !== 'mute';
  const others = keepBg ? 'other people, scene background, camera movement and lighting' : 'other people and camera movement';

  if (style === 'h3_6section') {
    const defs = [
      'subject_definitions:',
      `<Subject 1> is ${subjectLead} from <Picture 1>.`,
    ];
    for (let i = 2; i <= extraN + 1; i++) {
      defs.push(`<Picture ${i}> provides supplementary outfit or prop details for <Subject 1>.`);
    }
    defs.push(`<Subject 2> is ${target} in <Video 1>, the one being replaced.`);
    defs.push(`<Subject 3> is everything else in <Video 1>: the ${others}.`);
    defs.push('<Video 1> is the source reference video.');
    if (keepAudio) defs.push('<Audio 1> is the synchronized audio track of <Video 1> and is reused.');
    const ret = [
      '',
      'summary:',
      `[video editing + reference generation${keepAudio ? ' + audio reuse' : ''}] Replace <Subject 2> in <Video 1> with <Subject 1> while keeping <Subject 3> consistent.`,
      '',
      'retention_analysis:',
      '<Subject 1> (appears in [Shot 1]): fully_preserved - face, hairstyle, skin tone, and outfit from <Picture 1>.',
      '<Subject 2> (position and motion): attribute_transfer - exact posture, position, actions, and timing transferred to <Subject 1>.',
      `<Subject 3> (appears in [Shot 1]): fully_preserved - ${others} stay consistent with <Video 1>.`,
    ];
    if (keepAudio) ret.push('<Audio 1>: fully_copy - original synchronized audio track reused 1:1.');
    const tail = [
      '',
      'detailed_description:',
      `[Shot 1] In the same framing as <Video 1>, <Subject 1> occupies the exact position of ${target}${extraList ? `, incorporating details from ${extraList},` : ','} performing the same actions and timing while ${others} match <Video 1>.`,
      '',
      'overall_soundscape:',
      keepAudio ? 'The original synchronized audio of <Audio 1> continues uninterrupted.' : 'Natural ambient sound matching the scene.',
      '',
      'non_diegetic_music:',
      'N/A',
    ];
    syncSwapField('customPrompt', [...defs, ...ret, ...tail].join('\n'));
    return;
  }

  const extraClause = extraList ? ` (incorporating details from ${extraList})` : '';
  syncSwapField('customPrompt', `Replace ${target} in <Video 1> with ${role} from <Picture 1>${extraClause}, keeping the exact face, hairstyle, skin tone, and clothing from <Picture 1> consistent in every frame, repeating the same actions and timing, and keeping the ${others} from <Video 1>.`);
}

/* ================= RECIPES & COMFYUI EXTRACTOR ================= */
function showRecipeHover(id) {
  const tip = document.getElementById('recipeHoverTip');
  if (!tip) return;
  if (!id) {
    const active = recipes.find(x => x.id === activeRecipeId);
    if (active) {
      tip.innerHTML = `<strong>当前流派 · ${esc(active.builtin ? active.name : I18n.protect(active.name))}：</strong>${esc(active.desc || '')}`;
    } else if (state.video.proCustomized) {
      tip.innerHTML = `<strong>手动调参模式：</strong>当前未使用预设流派，防呆引擎正在实时拦截采样器 / LoRA / CFG / 分窗等参数冲突。`;
    } else {
      tip.innerHTML = `<strong>自动省心模式：</strong>按当前硬件与子模式自动匹配最佳底座与 LoRA；鼠标悬停上方 6 张卡片可查看各流派详情。`;
    }
    return;
  }
  if (id === '__auto__') {
    tip.innerHTML = `<strong>自动 / 重置默认：</strong>清空所有手动残留（Sigmas / Warmup / DWD / Shift），回到省心自动匹配与显存防爆状态。`;
    return;
  }
  const r = recipes.find(x => x.id === id);
  if (r) {
    tip.innerHTML = `<strong>${esc(r.builtin ? r.name : I18n.protect(r.name))}：</strong>${esc(r.desc || '')}`;
  }
}

function renderRecipePills() {
  const row = document.getElementById('recipePillRow');
  const builtins = recipes.filter(r => r.builtin);
  const customs = recipes.filter(r => !r.builtin);
  if (row) {
    const cards = builtins.map(r => {
      const title = r.short_name || r.name;
      const sub = r.short_sub || r.badge || '';
      const isAct = activeRecipeId === r.id;
      return `<button class="rcard ${isAct ? 'active' : ''}" title="${esc((r.name || '') + '：' + (r.desc || ''))}"
        onmouseenter="showRecipeHover('${esc(r.id)}')" onfocus="showRecipeHover('${esc(r.id)}')" onmouseleave="showRecipeHover('')"
        onclick="applyRecipe('${esc(r.id)}')">
        <div class="rcard-top"><span class="rcard-t">${esc(title)}</span>${r.badge ? `<span class="rcard-tag">${esc(r.badge)}</span>` : ''}</div>
        <div class="rcard-s">${esc(sub)}</div>
      </button>`;
    });
    row.innerHTML = cards.join('');
  }
  const rstBtn = document.getElementById('btnResetRecipeAuto');
  if (rstBtn) {
    rstBtn.classList.toggle('btn-blue', !activeRecipeId);
    rstBtn.textContent = !activeRecipeId && state.video.proCustomized ? '手动调参 · 重置自动' : '恢复自动默认';
  }
  const custWrap = document.getElementById('customRecipeWrap');
  const custSel = document.getElementById('customRecipeSel');
  if (custWrap && custSel) {
    custWrap.classList.toggle('hidden', customs.length === 0);
    custSel.innerHTML = `<option value="">选择已保存的自定义 / ComfyUI 配方 (${customs.length})...</option>` +
      customs.map(r => `<option value="${esc(r.id)}" data-i18n-skip>${esc(r.name)}</option>`).join('');
    if (customs.some(r => r.id === activeRecipeId)) custSel.value = activeRecipeId;
  }
  showRecipeHover('');
  syncBeginnerRecipeSelect();
}

function deleteSelectedCustomRecipe() {
  const id = document.getElementById('customRecipeSel')?.value;
  if (!id) return toast('请先在下拉菜单选择要删除的自定义配方');
  deleteRecipe(id);
}

function applyRecipe(id, opts = {}) {
  const r = recipes.find(x => x.id === id);
  if (!r) return;
  activeRecipeId = id;
  state.video.proCustomized = false;
  const p = r.params || {};
  const isCustom = !r.builtin;
  const dits = (appStatus?.models?.available_dit || []).filter(d => d.role !== 'image');
  const loras = appStatus?.models?.available_loras || [];
  const dwds = appStatus?.models?.available_dwd_adapters || [];

  // Restore saved expert override before option matching so custom combos stay enabled
  if (isCustom && typeof p.expert_override === 'boolean' && p.expert_override !== expertOverride) {
    toggleExpertOverride(p.expert_override, { skipSave: true });
  }

  // L1 + L2: Resolve checkpoint cleanly (exact match first for user-saved recipes)
  const ckptSel = document.getElementById('pvCkpt');
  if (isCustom && p.checkpoint && ckptSel && [...ckptSel.options].some(o => o.value === p.checkpoint)) {
    ckptSel.value = p.checkpoint;
  } else {
    let wantRole = p.prefer_role || '';
    if (wantRole === 'auto_submode') {
      wantRole = (state.video.submode === 'multiref' || (state.video.submode === 'standard' && state.video.singlePath)) ? 'ref2va' : 'fl2va';
    }
    if (wantRole) {
      let matchDit = null;
      if (p.prefer_precision) {
        matchDit = dits.find(d => d.role === wantRole && d.precision === p.prefer_precision);
      }
      if (!matchDit) matchDit = dits.find(d => d.role === wantRole);
      if (ckptSel) ckptSel.value = matchDit ? matchDit.filename : 'auto';
    } else if (ckptSel) {
      ckptSel.value = 'auto';
    }
  }
  const dqEl = document.getElementById('pvDitQuant');
  const aqEl = document.getElementById('pvAttnQuant');
  const lmEl = document.getElementById('pvLoraMode');
  if (dqEl) dqEl.value = (isCustom && p.dit_quant && [...dqEl.options].some(o => o.value === p.dit_quant)) ? p.dit_quant : 'auto';
  if (aqEl) aqEl.value = (isCustom && p.attn_quant && [...aqEl.options].some(o => o.value === p.attn_quant)) ? p.attn_quant : 'auto';
  if (lmEl) lmEl.value = (isCustom && p.lora_mode && [...lmEl.options].some(o => o.value === p.lora_mode)) ? p.lora_mode : 'auto';

  const lora2El = document.getElementById('pvLora2');
  const lora2StrEl = document.getElementById('pvLora2Str');
  if (isCustom && p.lora2 && lora2El && [...lora2El.options].some(o => o.value === p.lora2)) {
    lora2El.value = p.lora2;
    if (lora2StrEl && p.lora2_strength != null) lora2StrEl.value = p.lora2_strength;
  } else {
    if (lora2El) lora2El.value = '';
    if (lora2StrEl) lora2StrEl.value = 0.8;
  }
  state.video.extraLoras = (isCustom && Array.isArray(p.extra_loras)) ? p.extra_loras.map(x => ({ ...x })) : [];
  renderExtraLoras('video');

  // DWD adapter (explicitly cleared unless recipe requests one!)
  const dwdEl = document.getElementById('pvDwd');
  if (dwdEl) {
    if (p.dwd_adapter === 'auto_pih3') {
      dwdEl.value = dwds[0]?.filename || '';
    } else if (p.dwd_adapter && [...dwdEl.options].some(o => o.value === p.dwd_adapter)) {
      dwdEl.value = p.dwd_adapter;
    } else {
      dwdEl.value = '';
    }
  }

  refreshCompatibilitySelects();

  // L3: LoRA & Sampling (ALWAYS reset every sampling field so zero stale parameters survive!)
  const targetRole = inferVideoTargetRoleJs();
  let chosenLora = 'none';
  if (p.lora === 'none') chosenLora = 'none';
  else if (p.lora === 'auto_lightx2v') {
    const lx = loras.find(l => l.filename.toLowerCase().includes('fl2v_turbo_8step'));
    chosenLora = lx ? lx.filename : 'auto';
  } else if (p.lora === 'auto_anyflow2') {
    const af = loras.find(l => l.filename.toLowerCase().includes('anyflow') && l.role === targetRole)
            || loras.find(l => l.filename.toLowerCase().includes('anyflow'));
    chosenLora = af ? af.filename : 'auto';
  } else if (p.lora === 'auto_pika') {
    const pk = loras.find(l => l.filename.toLowerCase().includes('pika') && l.role === targetRole)
            || loras.find(l => l.filename.toLowerCase().includes('pika'));
    chosenLora = pk ? pk.filename : 'auto';
  } else if (p.lora) {
    const sel = document.getElementById('pvLora');
    const canUse = [...(sel?.options || [])].some(o => o.value === p.lora && (expertOverride || !o.disabled));
    chosenLora = canUse ? p.lora : 'auto';
  }
  syncVidField('lora', chosenLora, { skipAlign: true });
  syncVidField('loraStr', p.lora_strength != null ? p.lora_strength : 1.0);

  document.getElementById('pvSampler').value = p.sampler || 'auto';
  document.getElementById('pvSteps').value = isCustom ? (p.steps ?? 0) : (p.knots ? 0 : (p.steps ?? 0));
  document.getElementById('pvShift').value = p.shift || '';
  document.getElementById('pvCfg').value = p.cfg ?? 1.0;
  document.getElementById('pvNegWrap').classList.toggle('hidden', Number(p.cfg || 1) <= 1);
  document.getElementById('pvKnots').value = p.knots || '';
  const schedEl = document.getElementById('pvScheduler');
  if (schedEl) schedEl.value = (isCustom && p.scheduler_preset != null) ? p.scheduler_preset : (p.knots ? 'custom' : '');
  document.getElementById('pvSpark').value = p.spark_mode || 'auto';
  syncSparkReblockReuse('video', p.spark_reblock_reuse || 'on');
  const spectralEl = document.getElementById('pvSpectral');
  if (spectralEl) spectralEl.value = (isCustom && p.spectral) ? p.spectral : 'off';
  document.getElementById('pvTau').value = p.spark_tau ?? '';
  document.getElementById('pvWarm').value = p.spark_warmup ?? '';
  document.getElementById('pvMinRows').value = p.spark_min_rows ?? '';
  document.getElementById('pvStepCache').value = p.step_cache || 'off';
  const wm = p.window_mode || 'auto';
  document.getElementById('pvWinMode').value = wm;
  document.getElementById('pvWinManualRow').classList.toggle('hidden', wm !== 'manual');
  document.getElementById('pvWinF').value = p.window_frames || 141;
  document.getElementById('pvWinO').value = p.window_overlap || 39;
  // Reset advanced controls too so applying a recipe never leaves stale values behind.
  { const g = document.getElementById('pvGuidance'); if (g) g.value = (isCustom && p.guidance) ? p.guidance : 'off'; }
  { const sl = document.getElementById('pvSlg'); if (sl) sl.value = (isCustom && p.slg) ? p.slg : ''; }
  const _recOpt = (id, val, fb) => { const el = document.getElementById(id); if (el) el.value = [...el.options].some(o => o.value === val) ? val : fb; };
  _recOpt('pvWinBlend', (isCustom && p.window_blend) || 'auto', 'auto');
  _recOpt('pvWinRope', (isCustom && p.window_rope) || 'local', 'local');
  _recOpt('pvRefinerResidency', (isCustom && p.refiner_residency) || 'auto', 'auto');
  _recOpt('pvMetadataMode', (isCustom && p.metadata_mode) || 'embed', 'embed');
  _recOpt('pvResidency', (isCustom && p.residency) || 'auto', 'auto');
  _recOpt('pvOneShot', (isCustom && p.one_shot) || 'auto', 'auto');

  if (p.text_encoder) {
    const teSel = document.getElementById('pvTextEnc');
    if ([...teSel.options].some(o => o.value === p.text_encoder)) teSel.value = p.text_encoder;
  }
  if (!opts.preserveCanvas) {
    if (p.size) {
      const pair = _parseSizePairJs(p.size, 2560);
      if (pair) { state.video.customW = pair[0]; state.video.customH = pair[1]; }
    }
    if (p.aspect) syncVidField('aspect', p.aspect);
    if (p.mp) syncVidField('mp', p.mp);
    if (p.seconds) {
      const durOpts = ['2.5','3','5','10','15','20','30','45','60','90','120'];
      const sStr = String(p.seconds);
      if (durOpts.includes(sStr)) onVidDurPreset('p', sStr);
      else { onVidDurPreset('p', 'custom'); syncVidField('seconds', p.seconds); }
    }
  }
  // 流派可能携带当前引擎不支持的采样器/组合：应用后重新执行防呆并回落到安全值，避免提交禁用项。
  enforceManualFoolproofing();
  renderRecipePills();
  updateBeginnerSyncBanner();
  drawSig();
  schedulePreview(true);
  toast('已应用流派：' + (r.builtin ? r.name : I18n.protect(r.name)));
}

async function saveCurrentAsRecipe() {
  const name = prompt(I18n.text('给当前专业采样配方起个名字：'), I18n.text('我的自定义配方') + ' ' + (recipes.filter(x => !x.builtin).length + 1));
  if (!name || !name.trim()) return;
  const params = {
    prefer_role: inferVideoTargetRoleJs(),
    checkpoint: document.getElementById('pvCkpt')?.value || 'auto',
    dit_quant: document.getElementById('pvDitQuant')?.value || 'auto',
    attn_quant: document.getElementById('pvAttnQuant')?.value || 'auto',
    lora: state.video.lora, lora_strength: state.video.loraStr,
    lora_mode: document.getElementById('pvLoraMode')?.value || 'auto',
    lora2: document.getElementById('pvLora2')?.value || '',
    lora2_strength: numOr(document.getElementById('pvLora2Str')?.value, 0.8),
    extra_loras: _serializeExtraLoras('video'),
    dwd_adapter: document.getElementById('pvDwd').value,
    sampler: document.getElementById('pvSampler').value,
    scheduler_preset: document.getElementById('pvScheduler')?.value || '',
    steps: Number(document.getElementById('pvSteps').value) || 0,
    cfg: Number(document.getElementById('pvCfg').value) || 1.0,
    shift: document.getElementById('pvShift').value.trim(),
    knots: document.getElementById('pvKnots').value.trim(),
    spark_mode: document.getElementById('pvSpark').value,
    spark_reblock_reuse: state.video.sparkReblockReuse || 'on',
    spark_tau: document.getElementById('pvTau').value ? Number(document.getElementById('pvTau').value) : null,
    spark_warmup: document.getElementById('pvWarm').value ? Number(document.getElementById('pvWarm').value) : null,
    spark_min_rows: document.getElementById('pvMinRows').value ? Number(document.getElementById('pvMinRows').value) : null,
    step_cache: document.getElementById('pvStepCache').value,
    spectral: document.getElementById('pvSpectral')?.value || 'off',
    window_mode: document.getElementById('pvWinMode').value,
    text_encoder: document.getElementById('pvTextEnc').value,
    expert_override: !!expertOverride,
    aspect: state.video.aspect, mp: state.video.mp, seconds: state.video.seconds,
    size: state.video.aspect === 'custom' ? getActiveCanvasSize('video') : ''
  };
  try {
    const res = await apiJson('/api/recipes', { method: 'POST', body: JSON.stringify({ name: name.trim(), params }) });
    await loadRecipes(); // 后端 save 仅返回 {ok,recipe}，重新 GET 拿全量列表
    activeRecipeId = res.recipe.id;
    state.video.proCustomized = false;
    renderRecipePills();
    updateBeginnerSyncBanner();
    toast('已永久保存到 studio_recipes.json：' + I18n.protect(res.recipe.name));
  } catch (err) { toast(err.message); }
}

async function deleteRecipe(id) {
  if (!(await appConfirm(I18n.text('确定删除该自定义配方？'), { confirmText: I18n.text('删除'), danger: true }))) return;
  try {
    await apiJson('/api/recipes/' + encodeURIComponent(id), { method: 'DELETE' });
    await loadRecipes(); // 后端 delete 仅返回 {ok,deleted,id}，重新 GET 拿全量列表
    if (activeRecipeId === id) activeRecipeId = '';
    renderRecipePills();
    updateBeginnerSyncBanner();
    toast('已删除自定义配方');
  } catch (err) { toast(err.message); }
}

function invalidateParsedComfy() {
  parsedComfyCache = null;
  const out = document.getElementById('comfyParseResult');
  if (out) out.innerHTML = '';
  document.getElementById('comfySaveNameWrap')?.classList.add('hidden');
  const btn = document.getElementById('btnSaveComfyRecipe');
  if (btn) btn.disabled = true;
}

async function parseComfyJson() {
  const raw = document.getElementById('comfyJsonInput').value.trim();
  if (!raw) {
    invalidateParsedComfy();
    return toast('请先粘贴或打开 ComfyUI JSON 文件');
  }
  try {
    const res = await apiJson('/api/recipes/parse-comfy', { method: 'POST', body: JSON.stringify({ raw_json: raw }) });
    // 后端返回 {ok,recipe:{id,name,desc,badge,source,params},unrecognized:[]}；由 recipe.params 派生高亮/映射/建议名。
    const recipe = res.recipe || {};
    const params = recipe.params || {};
    const highlights = Object.keys(params)
      .filter(k => !k.startsWith('_') && params[k] !== '' && params[k] != null)
      .map(k => ({ key: k, value: String(params[k]) }));
    const unrecognized = Array.isArray(res.unrecognized) ? res.unrecognized : [];
    parsedComfyCache = { params, extracted_prompt: params.prompt || '', recipe };
    const out = document.getElementById('comfyParseResult');
    out.innerHTML = `
      <div style="background:var(--green-s);border:1px solid var(--green-l);border-radius:10px;padding:11px 13px;">
        <strong style="color:var(--green);">已提取的高价值画质参数 (${highlights.length} 项)</strong>
        <div style="margin-top:6px;display:flex;flex-direction:column;gap:4px;color:var(--ink-2);">
          ${highlights.map(h => `<div>• <b>${esc(h.key)}</b>：${esc(h.value)}</div>`).join('')}
        </div>
      </div>
      ${'' /* 后端暂不返回 mapped 说明，保留空态 */}
      ${unrecognized.length ? `<div style="background:var(--soft);border:1px solid var(--line);border-radius:10px;padding:10px 13px;color:var(--ink-3);"><strong>已自动跳过 (无法识别的节点)</strong>${unrecognized.map(m => `<div style="margin-top:3px;">• ${esc(m)}</div>`).join('')}</div>` : ''}
    `;
    document.getElementById('comfyRecipeName').value = recipe.name || '导入的 ComfyUI 配方';
    document.getElementById('comfySaveNameWrap').classList.remove('hidden');
    document.getElementById('btnSaveComfyRecipe').disabled = false;
  } catch (err) {
    invalidateParsedComfy();
    toast(err.message);
  }
}

async function saveParsedComfyRecipe() {
  if (!parsedComfyCache) return;
  const name = document.getElementById('comfyRecipeName').value.trim() || '导入的 ComfyUI 配方';
  try {
    const res = await apiJson('/api/recipes', {
      method: 'POST',
      body: JSON.stringify({ name, source: 'comfyui', badge: 'ComfyUI导入', desc: '从 ComfyUI JSON 提取保存', params: parsedComfyCache.params })
    });
    await loadRecipes(); // 后端 save 返回 {ok,recipe}（无全量 recipes），重新 GET 保证列表最新
    if (document.getElementById('comfyImportPrompt').checked) {
      if (parsedComfyCache.extracted_prompt) syncVidField('prompt', parsedComfyCache.extracted_prompt);
      if (parsedComfyCache.params?.seed >= 0) document.getElementById('pvSeed').value = parsedComfyCache.params.seed;
    }
    applyRecipe(res.recipe.id);
    closeModal('comfyModal');
  } catch (err) { toast(err.message); }
}

function drawSig() {
  const el = document.getElementById('pvKnots');
  if (!el) return;
  const raw = el.value.trim();
  const vals = raw ? raw.split(/[\s,，]+/).filter(Boolean).map(Number) : [];
  const svg = document.getElementById('pvSigSvg');
  const st = document.getElementById('pvSigSt');
  let valid = vals.length >= 2 && vals.every(n => !Number.isNaN(n) && n >= 0 && n <= 1);
  for (let i = 1; i < vals.length; i++) if (!(vals[i] < vals[i - 1])) valid = false;
  let h = `<line x1="24" y1="8" x2="390" y2="8" stroke="#E5E7EB" stroke-dasharray="3 3"/><line x1="24" y1="50" x2="390" y2="50" stroke="#E5E7EB"/>
           <text x="2" y="12" fill="#9CA3AF" font-size="9.5" class="mono">1.0</text><text x="2" y="53" fill="#9CA3AF" font-size="9.5" class="mono">0.0</text>`;
  if (!raw || !valid) {
    st.style.color = raw ? 'var(--red)' : 'var(--ink-3)';
    st.textContent = raw ? '需 0~1 严格递减' : '自动步数';
    svg.innerHTML = h; return;
  }
  st.style.color = 'var(--green)'; st.textContent = `${vals.length - 1} 步`;
  const pts = vals.map((v, i) => [24 + (366 * i) / (vals.length - 1), 50 - v * 42]);
  const d = pts.map((p, i) => (i ? 'L' : 'M') + p[0].toFixed(1) + ',' + p[1].toFixed(1)).join(' ');
  h += `<path d="${d} L390,50 L24,50 Z" fill="rgba(37,99,235,0.10)"/><path d="${d}" fill="none" stroke="#2563EB" stroke-width="2"/>`;
  pts.forEach(p => { h += `<circle cx="${p[0].toFixed(1)}" cy="${p[1].toFixed(1)}" r="2.4" fill="#2563EB"/>`; });
  svg.innerHTML = h;
}

function buildTaskPayload(forSubmit = false) {
  const isPro = mode === 'pro';
  if (task === 'swap') {
    const clipDur = state.swap.durMode === 'preview_5s' ? 5.0 : (state.swap.vidMeta?.duration || 15.0);
    const isRemake = state.swap.engine === 'viggle_swap' || state.swap.engine === 'viggle_edit';
    const body = {
      swap_engine: state.swap.engine || 'ref2va',
      checkpoint: isPro ? document.getElementById('psCkpt').value : 'auto',
      lora: isRemake ? 'none' : state.swap.lora,
      lora_strength: state.swap.loraStr,
      extra_loras: (isPro && !isRemake) ? _serializeExtraLoras('swap') : [],
      dit_quant: isPro ? (document.getElementById('psDitQuant')?.value || 'auto') : 'auto',
      attn_quant: isPro ? (document.getElementById('psAttnQuant')?.value || 'auto') : 'auto',
      vae_dec_quant: isPro ? (document.getElementById('psVaeDec')?.value || 'int8') : 'int8',
      text_encoder: isPro ? document.getElementById('psTextEnc').value : '',
      ref_tokens: (!isRemake && isPro) ? document.getElementById('psRefTokens').value : 'full',
      use_codecopsd: !isRemake && isPro && document.getElementById('psRefTokens').value === 'codec',
      ref_cache: isPro ? (document.getElementById('psRefCache')?.value || 'off') : 'off',
      pins: isRemake ? (state.swap.pins || '') : '',
      keyframe_until: isRemake ? (state.swap.keyframeUntil ?? 0.9) : 0.9,
      ref_mask: isPro ? state.swap.maskPath : '',
      role_image: state.swap.rolePath || (forSubmit ? '' : (state.swap.refmods.length ? '' : '<role_image>')),
      extra_ref_images: (!isPro && !isRemake) ? [] : state.swap.extraRefs.map(x => isRemake ? x.path : _formatRefWithModifiers(x)),
      refmods: _normalizeRefmodItems(state.swap.refmods),
      guide_video: state.swap.vidPath || (forSubmit ? '' : '<guide_video>'),
      role_desc: state.swap.roleDesc,
      target_desc: state.swap.target,
      extra_ref_roles: resolveSwapExtraRoles(),
      swap_scene_note: String(state.swap.sceneNote || ''),
      custom_prompt: (isPro || state.swap.engine === 'viggle_edit') ? state.swap.customPrompt : '',
      char_type: state.swap.charType,
      prompt_style: isPro ? document.getElementById('pSwapStyle').value : 'concise',
      is_turnaround: state.swap.isTurnaround,
      keep_bg: isPro ? document.getElementById('psKeepBg').checked : true,
      // viggle_edit uses pins/keyframes (no blur preprocessing) — never leak a stale blurMode
      blur_mode: state.swap.engine === 'viggle_edit' ? 'none' : (state.swap.blurMode || 'none'),
      guide_mp: isPro ? document.getElementById('psGuideMp').value : 'auto',
      duration_mode: state.swap.durMode,
      start_sec: state.swap.startSec,
      aspect: state.swap.aspect,
      mp: state.swap.mp,
      size: state.swap.aspect === 'custom' ? getActiveCanvasSize('swap') : 'auto',
      steps: isPro ? Math.round(numOr(document.getElementById('psSteps').value, 0)) : 0,
      spark_mode: isPro ? (document.getElementById('psSpark')?.value || 'auto') : 'auto',
      spark_reblock_reuse: isPro ? (state.swap.sparkReblockReuse || document.getElementById('psSparkReblockReuse')?.value || 'on') : 'on',
      spectral: isPro ? (document.getElementById('psSpectral')?.value || 'off') : 'off',
      window_mode: isPro ? (document.getElementById('psWinMode')?.value || 'auto') : 'auto',
      window_frames: isPro ? Math.round(numOr(document.getElementById('psWinF')?.value, 141)) : 141,
      window_overlap: isPro ? Math.round(numOr(document.getElementById('psWinO')?.value, 39)) : 39,
      window_blend: isPro ? (document.getElementById('psWinBlend')?.value || 'auto') : 'auto',
      audio_mode: isPro ? document.getElementById('psAudio').value : 'auto',
      crf: isPro ? Math.round(numOr(document.getElementById('psCrf').value, 16)) : 16,
      pix_fmt: isPro ? document.getElementById('psPixFmt').value : 'yuv420p',
      cuda_graph: isPro ? document.getElementById('psCudaGraph').value : 'auto',
      seed: isPro ? Math.round(numOr(document.getElementById('psSeed').value, -1)) : -1,
      out_name: state.swap.outName || '',
      out_dir: state.swap.outDir || '',
      batch_count: Number(state.swap.batchCount) || 1,
      batch_seed_mode: state.swap.batchSeedMode || 'random',
      upscaler: state.swap.upscaler || 'off',
      upscaler_scale: Number(state.swap.upscalerScale) || 2,
      upscaler_quant: state.swap.upscalerQuant || 'int8',
      upscaler_detail: Number.isFinite(Number(state.swap.upscalerDetail)) ? Number(state.swap.upscalerDetail) : 1.0,
      upscaler_interval: Math.round(numOr(state.swap.upscalerInterval, 15)),
      upscaler_color_fix: state.swap.upscalerColorFix || 'lab',
      upscaler_tile: Math.round(numOr(state.swap.upscalerTile, 0)),
      latent_upscaler: state.swap.latentUpscaler || 'off',
      latent_upscaler_mode: state.swap.latentUpscalerMode || 'split',
      latent_upscaler_s1: state.swap.latentUpscalerS1 > 0 ? Math.round(numOr(state.swap.latentUpscalerS1, 0)) : 0,
      latent_upscaler_s2: state.swap.latentUpscalerS2 > 0 ? Math.round(numOr(state.swap.latentUpscalerS2, 0)) : 0,
      latent_upscaler_split_sigma: state.swap.latentUpscalerSplitSigma !== '' && state.swap.latentUpscalerSplitSigma != null ? Number(state.swap.latentUpscalerSplitSigma) : null,
      latent_upscaler_denoise: numOr(state.swap.latentUpscalerDenoise, 0.45),
      latent_upscaler_scale: Number(state.swap.latentUpscalerScale) || 2,
      latent_upscaler_size: state.swap.latentUpscalerSize || '',
      latent_upscaler_spark_warmup: state.swap.latentUpscalerSparkWarmup || '',
      controlnet: isPro ? (state.swap.controlnet || 'off') : 'off',
      control_media: isPro ? (state.swap.controlMedia || '') : '',
      controlnet_strength: numOr(state.swap.controlStrength, 1.0),
      controlnet_start: numOr(state.swap.controlStart, 0.0),
      controlnet_end: numOr(state.swap.controlEnd, 1.0),
      dials: isPro ? _serializeDials('swap') : [],
      extra_args: isPro ? document.getElementById('psExtra').value : '',
      expert_override: isPro && expertOverride
    };
    if (!forSubmit) body.clip_duration = clipDur;
    return body;
  }
  if (task === 'upscale') {
    return {
      input_path: state.upscale.inputPath || '',
      upscaler: state.upscale.upscaler || 'relayvsr',
      scale: Number(state.upscale.scale) || 2,
      quant: state.upscale.quant || 'int8',
      detail: Number.isFinite(Number(state.upscale.detail)) ? Number(state.upscale.detail) : 1.0,
      interval: Math.round(numOr(state.upscale.interval, 15)),
      color_fix: state.upscale.colorFix || 'lab',
      batch_size: Math.round(numOr(state.upscale.batchSize, 0)),
      overlap: Math.round(numOr(state.upscale.overlap, 2)),
      tile: Math.round(numOr(state.upscale.tile, 0)),
      tile_overlap: Math.round(numOr(state.upscale.tileOverlap, 64)),
      noise: Math.max(0, Math.min(2, numOr(state.upscale.noise, 1.0))),
      crf: isPro ? Math.round(numOr(document.getElementById('puCrf')?.value, 16)) : 16,
      pix_fmt: isPro ? (document.getElementById('puPixFmt')?.value || 'yuv420p') : 'yuv420p',
      seed: isPro ? Math.round(numOr(document.getElementById('puSeed')?.value, -1)) : -1,
      out_name: state.upscale.outName || '',
      out_dir: state.upscale.outDir || '',
      batch_count: Number(state.upscale.batchCount) || 1,
      batch_seed_mode: state.upscale.batchSeedMode || 'random',
      extra_args: isPro ? (document.getElementById('puExtra')?.value || '') : ''
    };
  }
  if (task === 'video') {
    const vsub = state.video.submode || 'standard';
    const isShotsRefmod = vsub === 'shots' && state.video.shotsMode === 'refmod';
    const isShotsFrames = vsub === 'shots' && !isShotsRefmod;
    const carrySampling = isPro || !!activeRecipeId || state.video.proCustomized;
    const dwdVal = carrySampling ? (document.getElementById('pvDwd')?.value || '') : '';
    const ckptVal = isPro
      ? (document.getElementById('pvCkpt')?.value || 'auto')
      : (dwdVal ? (document.getElementById('pvCkpt')?.value || 'auto') : 'auto');
    const cleanShots = vsub === 'shots'
      ? (state.video.shots || []).map(sh => {
          const copy = { prompt: String(sh.prompt || ''), seconds: Number(sh.seconds) || 5, chain: sh.chain !== false };
          // Preserve per-shot overrides verbatim (each maps to a valid --shots spec key)
          if (sh.frames != null && String(sh.frames).trim() !== '') copy.frames = Math.round(Number(sh.frames));
          if (sh.seed != null && String(sh.seed).trim() !== '') copy.seed = Math.round(Number(sh.seed));
          if (sh.cfg != null && String(sh.cfg).trim() !== '') copy.cfg = Number(sh.cfg);
          if (String(sh.prompt_neg || '').trim()) copy.prompt_neg = String(sh.prompt_neg);
          if (sh.lora) copy.lora = String(sh.lora);
          if (sh.sampler) copy.sampler = String(sh.sampler);
          if (sh.steps != null && String(sh.steps).trim() !== '') copy.steps = Math.round(Number(sh.steps));
          if (sh.knots) copy.knots = String(sh.knots);
          if (sh.shift) copy.shift = String(sh.shift);
          if (Array.isArray(sh.ref)) copy.ref = [...sh.ref];
          else if (typeof sh.ref === 'string' && sh.ref.trim()) copy.ref = sh.ref.trim();
          if (isShotsRefmod) {
            if (Array.isArray(sh.refmod) && sh.refmod.length) copy.refmod = [...sh.refmod];
            else if (typeof sh.refmod === 'string' && sh.refmod.trim()) copy.refmod = sh.refmod.trim();
          } else {
            if (sh.first_frame) copy.first_frame = sh.first_frame;
            if (sh.last_frame) copy.last_frame = sh.last_frame;
          }
          return copy;
        })
      : [];
    return {
      checkpoint: ckptVal,
      lora: state.video.lora, lora_strength: state.video.loraStr,
      lora_mode: isPro ? document.getElementById('pvLoraMode').value : 'auto',
      lora2: isPro ? document.getElementById('pvLora2').value : '',
      lora2_strength: isPro ? Math.max(0, Math.min(2, numOr(document.getElementById('pvLora2Str').value, 0.8))) : 0.8,
      extra_loras: isPro ? _serializeExtraLoras('video') : [],
      dwd_adapter: dwdVal,
      text_encoder: isPro ? document.getElementById('pvTextEnc').value : '',
      dit_quant: isPro ? document.getElementById('pvDitQuant').value : 'auto',
      attn_quant: isPro ? document.getElementById('pvAttnQuant').value : 'auto',
      vae_enc_quant: isPro ? document.getElementById('pvVaeEnc').value : 'auto',
      vae_dec_quant: isPro ? document.getElementById('pvVaeDec').value : 'auto',
      cuda_graph: isPro ? document.getElementById('pvCudaGraph').value : 'auto',
      ref_vlm_drop: isPro ? document.getElementById('pvRefVlmDrop').value : 'auto',
      ref_cache: isPro ? (document.getElementById('pvRefCache')?.value || 'off') : 'off',
      crf: isPro ? Math.round(numOr(document.getElementById('pvCrf').value, 16)) : 16,
      pix_fmt: isPro ? document.getElementById('pvPixFmt').value : 'yuv420p',
      prompt: vsub === 'shots' ? '' : state.video.prompt,
      prompt_neg: carrySampling ? (document.getElementById('pvNeg')?.value || '') : '',
      keep_raw_prompt: isPro ? document.getElementById('pvKeepRaw').checked : false,
      video_submode: vsub,
      ref_image: vsub === 'standard' ? state.video.singlePath : '',
      ref_items: vsub === 'multiref' ? state.video.multiItems.map(x => _formatRefWithModifiers(x)) : [],
      first_frame: (vsub === 'fl2va' || isShotsFrames) ? state.video.firstPath : '',
      last_frame: (vsub === 'fl2va' || isShotsFrames) ? state.video.lastPath : '',
      audio_file: state.video.audioMode === 'custom_file' ? state.video.audioPath : '',
      canvas_path: vsub === 'inpaint' ? state.video.canvasPath : '',
      mask_path: vsub === 'inpaint' ? state.video.maskPath : '',
      mask_invert: vsub === 'inpaint' ? !!state.video.maskInvert : false,
      mask_grow: vsub === 'inpaint' ? Math.round(numOr(state.video.maskGrow, 0)) : 0,
      mask_feather: vsub === 'inpaint' ? Math.round(numOr(state.video.maskFeather, 0)) : 0,
      denoise: vsub === 'inpaint' ? (Number(state.video.denoise) || 0.85) : 0.85,
      diff_diffusion: vsub === 'inpaint' ? (state.video.diffDiffusion || 'auto') : 'auto',
      facefix: vsub === 'inpaint' ? !!state.video.facefix : false,
      refmods: (vsub !== 'shots' || isShotsRefmod) ? _normalizeRefmodItems(state.video.refmods) : [],
      shots: cleanShots,
      // BASE-09：全局参考图（≤9）走 --ref；与逐镜 shotRefmod（refmods 字段）共存不覆盖。
      shotsRefs: vsub === 'shots' ? (typeof shotsRefs !== 'undefined' ? shotsRefs.slice(0, 9) : []) : [],
      shots_follow_first: state.video.shotsFollowFirst !== false,
      shots_split_export: !!state.video.shotsSplitExport,
      aspect: state.video.aspect,
      mp: state.video.mp,
      size: state.video.aspect === 'custom' ? getActiveCanvasSize('video') : '',
      seconds: state.video.seconds,
      sampler: carrySampling ? document.getElementById('pvSampler').value : 'auto',
      steps: carrySampling ? Math.round(numOr(document.getElementById('pvSteps').value, 0)) : 0,
      cfg: carrySampling ? (Number(document.getElementById('pvCfg').value) || 1.0) : 1.0,
      shift: carrySampling ? document.getElementById('pvShift').value.trim() : '',
      knots: carrySampling ? document.getElementById('pvKnots').value.trim() : '',
      spark_mode: carrySampling ? document.getElementById('pvSpark').value : 'auto',
      spark_reblock_reuse: isPro ? (state.video.sparkReblockReuse || document.getElementById('pvSparkReblockReuse')?.value || 'on') : 'on',
      spark_tau: carrySampling && document.getElementById('pvTau').value ? Number(document.getElementById('pvTau').value) : null,
      spark_warmup: carrySampling && document.getElementById('pvWarm').value ? Number(document.getElementById('pvWarm').value) : null,
      spark_min_rows: carrySampling && document.getElementById('pvMinRows').value ? Number(document.getElementById('pvMinRows').value) : null,
      step_cache: carrySampling ? document.getElementById('pvStepCache').value : 'off',
      window_mode: isPro ? document.getElementById('pvWinMode').value : (dwdVal ? 'off' : 'auto'),
      window_frames: isPro ? Math.round(numOr(document.getElementById('pvWinF').value, 141)) : 141,
      window_overlap: isPro ? Math.round(numOr(document.getElementById('pvWinO').value, 39)) : 39,
      window_blend: isPro ? document.getElementById('pvWinBlend').value : 'auto',
      window_rope: isPro ? document.getElementById('pvWinRope').value : 'local',
      audio_mode: state.video.audioMode,
      // v0.5.0 新参数（dub/extend 子模式 + 专业参数，后端未启用能力时降级）
      dub_video: vsub === 'dub' ? (state.video.dubVideo || '') : '',
      extend_clip: vsub === 'extend' ? (state.video.extendClip || '') : '',
      extend_frames: vsub === 'extend' ? Math.round(numOr(state.video.extendFrames, 0)) : 0,
      extend_at: vsub === 'extend' && state.video.extendAt !== null && state.video.extendAt !== ''
        ? Math.round(numOr(state.video.extendAt, 0)) : null,
      extend_no_audio: vsub === 'extend' ? !!state.video.extendNoAudio : false,
      extend_soft: vsub === 'extend' ? !!state.video.extendSoft : false,
      extend_anchor: vsub === 'extend' ? (state.video.extendAnchor || 'auto') : 'auto',
      prefix_noise_aug: (() => {
        const extOn = vsub === 'extend';
        const blendVal = isPro ? String(document.getElementById('pvWinBlend')?.value || 'auto') : '';
        const blendOn = isPro && /^(pin|warmup)(:|$)/.test(blendVal);
        if (!extOn && !blendOn) return 0;
        const n = Number(state.video.extendPrefixNoise);
        return Number.isFinite(n) && n > 0 ? Math.min(0.5, Math.round(n * 10000) / 10000) : 0;
      })(),
      guidance: isPro ? (document.getElementById('pvGuidance')?.value || 'off') : 'off',
      slg: isPro ? (document.getElementById('pvSlg')?.value || '') : '',
      refiner_residency: isPro ? (document.getElementById('pvRefinerResidency')?.value || 'auto') : 'auto',
      residency: isPro ? (document.getElementById('pvResidency')?.value || 'auto') : 'auto',
      one_shot: isPro ? (document.getElementById('pvOneShot')?.value || 'auto') : 'auto',
      metadata_mode: isPro ? (document.getElementById('pvMetadataMode')?.value || 'embed') : 'embed',
      spectral: isPro ? (document.getElementById('pvSpectral')?.value || 'off') : 'off',
      seed: isPro ? Math.round(numOr(document.getElementById('pvSeed').value, -1)) : -1,
      out_name: state.video.outName || '',
      out_dir: state.video.outDir || '',
      batch_count: Number(state.video.batchCount) || 1,
      batch_seed_mode: state.video.batchSeedMode || 'random',
      upscaler: state.video.upscaler || 'off',
      upscaler_scale: Number(state.video.upscalerScale) || 2,
      upscaler_quant: state.video.upscalerQuant || 'int8',
      upscaler_detail: Number.isFinite(Number(state.video.upscalerDetail)) ? Number(state.video.upscalerDetail) : 1.0,
      upscaler_interval: Math.round(numOr(state.video.upscalerInterval, 15)),
      upscaler_color_fix: state.video.upscalerColorFix || 'lab',
      upscaler_tile: Math.round(numOr(state.video.upscalerTile, 0)),
      latent_upscaler: state.video.latentUpscaler || 'off',
      latent_upscaler_mode: state.video.latentUpscalerMode || 'split',
      latent_upscaler_s1: state.video.latentUpscalerS1 > 0 ? Math.round(numOr(state.video.latentUpscalerS1, 0)) : 0,
      latent_upscaler_s2: state.video.latentUpscalerS2 > 0 ? Math.round(numOr(state.video.latentUpscalerS2, 0)) : 0,
      latent_upscaler_split_sigma: state.video.latentUpscalerSplitSigma !== '' && state.video.latentUpscalerSplitSigma != null ? Number(state.video.latentUpscalerSplitSigma) : null,
      latent_upscaler_denoise: numOr(state.video.latentUpscalerDenoise, 0.45),
      latent_upscaler_scale: Number(state.video.latentUpscalerScale) || 2,
      latent_upscaler_size: state.video.latentUpscalerSize || '',
      latent_upscaler_spark_warmup: state.video.latentUpscalerSparkWarmup || '',
      controlnet: isPro ? (state.video.controlnet || 'off') : 'off',
      control_media: isPro ? (state.video.controlMedia || '') : '',
      controlnet_strength: numOr(state.video.controlStrength, 1.0),
      controlnet_start: numOr(state.video.controlStart, 0.0),
      controlnet_end: numOr(state.video.controlEnd, 1.0),
      dials: isPro ? _serializeDials('video') : [],
      extra_args: isPro ? document.getElementById('pvExtra').value : '',
      expert_override: isPro && expertOverride
    };
  }
  const imgSub = state.image.submode || 'standard';
  const isImgInpaint = imgSub === 'inpaint';
  return {
    image_submode: imgSub,
    checkpoint: isPro ? document.getElementById('piCkpt').value : 'auto',
    lora: state.image.lora, lora_strength: state.image.loraStr,
    extra_loras: isPro ? _serializeExtraLoras('image') : [],
    image_vae: isPro ? document.getElementById('piImgVae').value : 'auto',
    text_encoder: isPro ? document.getElementById('piTextEnc').value : '',
    prompt: state.image.prompt,
    keep_raw_prompt: isPro ? document.getElementById('piKeepRaw').checked : false,
    aspect: state.image.aspect,
    megapixels: state.image.mp,
    size: state.image.aspect === 'custom' ? getActiveCanvasSize('image') : '',
    ref_images: state.image.refs.map(x => _formatRefWithModifiers(x)),
    canvas_path: isImgInpaint ? state.image.canvasPath : '',
    mask_path: isImgInpaint ? state.image.maskPath : '',
    mask_invert: isImgInpaint ? !!state.image.maskInvert : false,
    mask_grow: isImgInpaint ? (Number(state.image.maskGrow) || 0) : 0,
    mask_feather: isImgInpaint ? (Number(state.image.maskFeather) || 0) : 0,
    denoise: isImgInpaint ? (Number(state.image.denoise) || 0.75) : 0.75,
    diff_diffusion: isImgInpaint ? (state.image.diffDiffusion || 'auto') : 'auto',
    facefix: isImgInpaint ? !!state.image.facefix : false,
    refmods: _normalizeRefmodItems(state.image.refmods),
    steps: isPro ? Math.round(numOr(document.getElementById('piSteps').value, 0)) : 0,
    cfg: isPro ? (Number(document.getElementById('piCfg').value) || 1.0) : 1.0,
    spectral: isPro ? (document.getElementById('piSpectral')?.value || 'off') : 'off',
    seed: isPro ? Math.round(numOr(document.getElementById('piSeed').value, -1)) : -1,
    out_name: state.image.outName || '',
    out_dir: state.image.outDir || '',
    batch_count: Number(state.image.batchCount) || 1,
    batch_seed_mode: state.image.batchSeedMode || 'random',
    upscaler: state.image.upscaler || 'off',
    upscaler_scale: Number(state.image.upscalerScale) || 2,
    upscaler_quant: state.image.upscalerQuant || 'int8',
    upscaler_detail: Number.isFinite(Number(state.image.upscalerDetail)) ? Number(state.image.upscalerDetail) : 1.0,
    upscaler_interval: Math.round(numOr(state.image.upscalerInterval, 15)),
    upscaler_color_fix: state.image.upscalerColorFix || 'lab',
    upscaler_tile: Math.round(numOr(state.image.upscalerTile, 0)),
    color_match: state.image.colorMatch || 'off',
    dials: isPro ? _serializeDials('image') : [],
    extra_args: isPro ? document.getElementById('piExtra').value : '',
    expert_override: isPro && expertOverride
  };
}

let readinessKey = "";
let modelReadiness = null;

function renderModelReadiness(result) {
  modelReadiness = result;
  const ready = Boolean(result?.ready);
  const reasons = result?.reasons || [];
  for (const prefix of ['b', 'p']) {
    const panel = document.getElementById(prefix + 'ModelReadiness');
    if (!panel) continue;
    panel.classList.toggle('is-blocked', reasons.length > 0);
    const message = panel.querySelector('span');
    if (message) message.textContent = ready ? '当前模式模型已就绪' : (reasons.join('；') || '正在检查当前模式的模型…');
    panel.querySelector('button')?.classList.toggle('hidden', ready || !reasons.length);
    for (const id of [prefix + 'Cta', prefix + 'QueueAdd']) {
      const button = document.getElementById(id);
      if (!button) continue;
      button.disabled = !ready;
    }
  }
}

function openModelReadinessDetails() {
  openModal('modelsModal');
  const fold = document.getElementById('mgrDetailsFold');
  if (fold) fold.open = true;
}

function schedulePreview(immediate = false) {
  updateStepSummaries();
  if (appStatus) {
    const p = buildTaskPayload(false);
    const key = JSON.stringify([task, appStatus.config?.models_dir, p.swap_engine, p.video_submode,
      p.image_submode, p.checkpoint, p.lora, p.lora2, p.extra_loras, p.text_encoder, p.image_vae, p.upscaler, p.spectral]);
    if (key !== readinessKey) {
      readinessKey = key;
      renderModelReadiness(null);
    }
  }
  ++previewSeq;
  clearTimeout(previewTimer);
  previewTimer = setTimeout(runLivePreview, immediate ? 15 : 130);
}

function updateCli() {
  schedulePreview();
}

async function applyFixPatch(patch) {
  if (!patch || typeof patch !== 'object') return;
  if (patch.recipe_id) {
    applyRecipe(patch.recipe_id, { preserveCanvas: true });
    return;
  }
  const setOptVal = (id, v) => { const el = document.getElementById(id); if (el && v != null) el.value = v; };
  // R13-01: text_quant is a global setting shared by all task kinds (--quant text=);
  // handle its conflict fix centrally before task branches and persist via /api/settings.
  if (patch.text_quant != null) {
    setOptVal('cfgTextQuant', patch.text_quant);
    if (appStatus && appStatus.config) appStatus.config.text_quant = patch.text_quant;
    try { await apiJson('/api/settings', { method: 'POST', body: JSON.stringify({ text_quant: patch.text_quant }) }); } catch (_) {}
  }
  if (task === 'upscale') {
    if (patch.upscaler != null) syncUpscaleField('upscaler', patch.upscaler);
    if (patch.scale != null || patch.upscaler_scale != null) syncUpscaleField('scale', patch.scale ?? patch.upscaler_scale);
    if (patch.quant != null || patch.upscaler_quant != null) syncUpscaleField('quant', patch.quant ?? patch.upscaler_quant);
    if (patch.tile != null || patch.upscaler_tile != null) syncUpscaleField('tile', patch.tile ?? patch.upscaler_tile);
    if (patch.tile_overlap != null) syncUpscaleField('tileOverlap', patch.tile_overlap);
    if (patch.overlap != null) syncUpscaleField('overlap', patch.overlap);
    if (patch.batch_size != null) syncUpscaleField('batchSize', patch.batch_size);
    if (patch.noise != null) syncUpscaleField('noise', patch.noise);
    if (patch.detail != null) syncUpscaleField('detail', patch.detail);
    if (patch.interval != null) syncUpscaleField('interval', patch.interval);
    if (patch.color_fix != null) syncUpscaleField('colorFix', patch.color_fix);
    if (patch.extra_args != null) setOptVal('puExtra', patch.extra_args);
  } else if (task === 'video') {
    if (patch.checkpoint != null) document.getElementById('pvCkpt').value = patch.checkpoint;
    if (patch.dit_quant != null) document.getElementById('pvDitQuant').value = patch.dit_quant;
    if (patch.attn_quant != null) document.getElementById('pvAttnQuant').value = patch.attn_quant;
    if (patch.vae_enc_quant != null) document.getElementById('pvVaeEnc').value = patch.vae_enc_quant;
    if (patch.vae_dec_quant != null) document.getElementById('pvVaeDec').value = patch.vae_dec_quant;
    if (patch.ref_cache != null) document.getElementById('pvRefCache').value = patch.ref_cache;
    if (patch.lora_mode != null) document.getElementById('pvLoraMode').value = patch.lora_mode;
    if (patch.lora2 != null) document.getElementById('pvLora2').value = patch.lora2;
    if (Array.isArray(patch.extra_loras)) { state.video.extraLoras = patch.extra_loras.map(x => ({ ...x })); renderExtraLoras('video'); }
    if (patch.extra_lora_mode != null && Array.isArray(state.video.extraLoras)) {
      state.video.extraLoras.forEach(x => { if (x.mode === 'fold' || x.mode === 'auto') x.mode = patch.extra_lora_mode; });
      renderExtraLoras('video');
    }
    if (patch.dwd_adapter != null) document.getElementById('pvDwd').value = patch.dwd_adapter;
    refreshCompatibilitySelects();
    if (patch.lora != null) syncVidField('lora', patch.lora, { skipAlign: true });
    if (patch.sampler != null) { document.getElementById('pvSampler').value = patch.sampler; state.video.proCustomized = true; }
    if (patch.steps != null) { document.getElementById('pvSteps').value = patch.steps; state.video.proCustomized = true; }
    if (patch.knots != null) { document.getElementById('pvKnots').value = patch.knots; state.video.proCustomized = true; }
    if (patch.shift != null) { document.getElementById('pvShift').value = patch.shift; state.video.proCustomized = true; }
    if (patch.cfg != null) {
      document.getElementById('pvCfg').value = patch.cfg;
      document.getElementById('pvNegWrap').classList.toggle('hidden', Number(patch.cfg) <= 1);
      state.video.proCustomized = true;
    }
    if (patch.step_cache != null) { document.getElementById('pvStepCache').value = patch.step_cache; state.video.proCustomized = true; }
    if (patch.spark_mode != null) { document.getElementById('pvSpark').value = patch.spark_mode; state.video.proCustomized = true; }
    if (patch.spectral != null) { const el = document.getElementById('pvSpectral'); if (el) el.value = patch.spectral; state.video.proCustomized = true; }
    // R11-01: sync guidance/slg/refiner_residency/metadata_mode fix patches back into the DOM.
    if (patch.guidance != null) { setOptVal('pvGuidance', patch.guidance); state.video.proCustomized = true; }
    if (patch.slg != null) { setOptVal('pvSlg', patch.slg); state.video.proCustomized = true; }
    if (patch.refiner_residency != null) setOptVal('pvRefinerResidency', patch.refiner_residency);
    if (patch.metadata_mode != null) setOptVal('pvMetadataMode', patch.metadata_mode);
    if ('spark_tau' in patch) document.getElementById('pvTau').value = patch.spark_tau ?? '';
    if ('spark_warmup' in patch) document.getElementById('pvWarm').value = patch.spark_warmup ?? '';
    if ('spark_min_rows' in patch) document.getElementById('pvMinRows').value = patch.spark_min_rows ?? '';
    if (patch.window_mode != null) {
      document.getElementById('pvWinMode').value = patch.window_mode;
      document.getElementById('pvWinManualRow').classList.toggle('hidden', patch.window_mode !== 'manual');
    }
    if (patch.window_frames != null) document.getElementById('pvWinF').value = patch.window_frames;
    if (patch.window_overlap != null) document.getElementById('pvWinO').value = patch.window_overlap;
    if (patch.window_blend != null) document.getElementById('pvWinBlend').value = patch.window_blend;
    if (patch.denoise != null) syncInpaintField('video', 'denoise', patch.denoise);
    if (patch.aspect != null) syncVidField('aspect', patch.aspect);
    if (patch.size != null) {
      const pair = _parseSizePairJs(patch.size, 2560);
      if (pair) { state.video.customW = pair[0]; state.video.customH = pair[1]; syncVidField('aspect', 'custom'); }
    }
    if (patch.mp != null) syncVidField('mp', patch.mp);
    if (patch.seconds != null) {
      const s = String(patch.seconds);
      if (['2.5', '3', '5', '10', '15', '20', '30', '45', '60', '90', '120'].includes(s)) onVidDurPreset('p', s);
      else { onVidDurPreset('p', 'custom'); syncVidField('seconds', patch.seconds, { keepCustom: true }); }
    }
    if (patch.audio_mode != null) syncVidField('audio', patch.audio_mode);
    // R8-01: conflict fix patches for dub/extend anchors and prefix noise were ignored here.
    if (patch.dub_video != null) {
      state.video.dubVideo = String(patch.dub_video || '');
      state.video.dubName = _shotBaseName(state.video.dubVideo);
      ['bVidDubName', 'pVidDubName'].forEach(id => { const el = document.getElementById(id); if (el) el.textContent = state.video.dubName || el.dataset.default || ''; });
    }
    if (patch.extend_clip != null) {
      state.video.extendClip = String(patch.extend_clip || '');
      state.video.extendName = _shotBaseName(state.video.extendClip);
      ['bVidExtendName', 'pVidExtendName'].forEach(id => { const el = document.getElementById(id); if (el) el.textContent = state.video.extendName || el.dataset.default || ''; });
    }
    if (patch.extend_frames != null) {
      state.video.extendFrames = Math.max(0, Math.round(Number(patch.extend_frames) || 0));
      ['bVidExtFrames', 'pVidExtFrames'].forEach(id => { const el = document.getElementById(id); if (el) el.value = state.video.extendFrames; });
    }
    if (patch.extend_at !== undefined) {
      state.video.extendAt = patch.extend_at === null || patch.extend_at === '' ? null : Math.round(Number(patch.extend_at) || 0);
      ['bVidExtAt', 'pVidExtAt'].forEach(id => { const el = document.getElementById(id); if (el) el.value = state.video.extendAt == null ? '' : state.video.extendAt; });
    }
    if (patch.extend_no_audio != null) {
      state.video.extendNoAudio = !!patch.extend_no_audio;
      ['bVidExtNoAudio', 'pVidExtNoAudio'].forEach(id => { const el = document.getElementById(id); if (el) el.checked = state.video.extendNoAudio; });
    }
    if (patch.extend_soft != null) {
      state.video.extendSoft = !!patch.extend_soft;
      ['bVidExtSoft', 'pVidExtSoft'].forEach(id => { const el = document.getElementById(id); if (el) el.checked = state.video.extendSoft; });
    }
    if (patch.extend_anchor != null) syncExtendAnchor(patch.extend_anchor);
    if (patch.prefix_noise_aug != null) syncExtendPrefixNoise(patch.prefix_noise_aug);
    if (patch.video_submode != null) setVidSubmode(patch.video_submode);
    if (patch.upscaler != null) syncChainedUpscale('video', 'upscaler', patch.upscaler);
    if (patch.upscaler_scale != null) syncChainedUpscale('video', 'scale', patch.upscaler_scale);
    if (patch.upscaler_quant != null) syncChainedUpscale('video', 'quant', patch.upscaler_quant);
    if (patch.upscaler_detail != null) syncChainedUpscale('video', 'detail', patch.upscaler_detail);
    if (patch.upscaler_interval != null) syncChainedUpscale('video', 'interval', patch.upscaler_interval);
    if (patch.upscaler_color_fix != null) syncChainedUpscale('video', 'colorFix', patch.upscaler_color_fix);
    if (patch.upscaler_tile != null) syncChainedUpscale('video', 'tile', patch.upscaler_tile);
    if (patch.latent_upscaler != null) syncLatentUpscale('video', 'latentUpscaler', patch.latent_upscaler);
    if (patch.latent_upscaler_mode != null) { setOptVal('pvLuMode', patch.latent_upscaler_mode); syncLatentUpscale('video', 'mode', patch.latent_upscaler_mode); }
    if (patch.latent_upscaler_s1 != null) { setOptVal('pvLuS1', patch.latent_upscaler_s1 || ''); syncLatentUpscale('video', 's1', patch.latent_upscaler_s1); }
    if (patch.latent_upscaler_s2 != null) { setOptVal('pvLuS2', patch.latent_upscaler_s2 || ''); syncLatentUpscale('video', 's2', patch.latent_upscaler_s2); }
    if ('latent_upscaler_split_sigma' in patch) { setOptVal('pvLuSplitSigma', patch.latent_upscaler_split_sigma ?? ''); syncLatentUpscale('video', 'splitSigma', patch.latent_upscaler_split_sigma ?? ''); }
    if (patch.latent_upscaler_denoise != null) { setOptVal('pvLuDenoise', patch.latent_upscaler_denoise); syncLatentUpscale('video', 'denoise', patch.latent_upscaler_denoise); }
    if (patch.latent_upscaler_size != null) { setOptVal('pvLuSize', patch.latent_upscaler_size); syncLatentUpscale('video', 'size', patch.latent_upscaler_size); }
    if (patch.latent_upscaler_spark_warmup != null) { setOptVal('pvLuSparkWarmup', patch.latent_upscaler_spark_warmup ?? ''); syncLatentUpscale('video', 'sparkWarmup', patch.latent_upscaler_spark_warmup ?? ''); }
    if (patch.residency != null) setOptVal('pvResidency', patch.residency);
    if (patch.one_shot != null) setOptVal('pvOneShot', patch.one_shot);
    if (patch.latent_upscaler_scale != null) { setOptVal('pvLuScaleSel', String(patch.latent_upscaler_scale)); syncLatentUpscale('video', 'scaleSel', patch.latent_upscaler_scale); }
    if (patch.controlnet != null) syncControlField('video', 'controlnet', patch.controlnet);
    if (patch.control_media != null && !patch.control_media) clearControlMedia('video');
    if (patch.controlnet_strength != null) { setOptVal('pvCnStr', patch.controlnet_strength); syncControlField('video', 'strength', patch.controlnet_strength); }
    if (patch.controlnet_start != null) { setOptVal('pvCnStart', patch.controlnet_start); syncControlField('video', 'start', patch.controlnet_start); }
    if (patch.controlnet_end != null) { setOptVal('pvCnEnd', patch.controlnet_end); syncControlField('video', 'end', patch.controlnet_end); }
    if (Array.isArray(patch.dials)) { state.video.dials = []; renderDialList('video'); }
    if (patch.spark_reblock_reuse != null) syncSparkReblockReuse('video', patch.spark_reblock_reuse);
    if (patch.ai_split_beats != null) {
      await aiVideoPrompt(null, { forceBeats: Number(patch.ai_split_beats) });
    }
    if (patch.extra_args != null) document.getElementById('pvExtra').value = patch.extra_args;
    if (state.video.proCustomized && activeRecipeId) {
      activeRecipeId = '';
      renderRecipePills();
      syncBeginnerRecipeSelect();
      updateBeginnerSyncBanner();
    }
    drawSig();
  } else if (task === 'swap') {
    if (patch.swap_engine != null) setSwapEngine(patch.swap_engine, { preserveCkpt: patch.checkpoint == null, preserveMp: true, silent: true });
    if (patch.checkpoint != null) document.getElementById('psCkpt').value = patch.checkpoint;
    if (patch.dit_quant != null) document.getElementById('psDitQuant').value = patch.dit_quant;
    if (patch.attn_quant != null) document.getElementById('psAttnQuant').value = patch.attn_quant;
    if (patch.vae_dec_quant != null) document.getElementById('psVaeDec').value = patch.vae_dec_quant;
    if (patch.ref_cache != null) document.getElementById('psRefCache').value = patch.ref_cache;
    if (patch.pins != null) syncSwapField('pins', patch.pins);
    if (patch.duration_mode != null) syncSwapField('dur', patch.duration_mode);
    if (patch.keyframe_until != null) syncSwapField('keyframeUntil', patch.keyframe_until);
    if (patch.ref_mask != null) {
      state.swap.maskPath = String(patch.ref_mask || '');
      const clrBtn = document.getElementById('psMaskClr');
      if (clrBtn) clrBtn.classList.toggle('hidden', !state.swap.maskPath);
      const mBtn = document.getElementById('psMaskBtn');
      if (mBtn) mBtn.textContent = _shotBaseName(state.swap.maskPath) || '上传黑白遮罩 (可选)';
    }
    refreshCompatibilitySelects();
    if (patch.lora != null) syncSwapField('lora', patch.lora);
    if (patch.lora_mode != null) setOptVal('psLoraMode', patch.lora_mode);
    if (patch.lora2 != null) setOptVal('psLora2', patch.lora2);
    if (Array.isArray(patch.extra_loras)) { state.swap.extraLoras = patch.extra_loras.map(x => ({ ...x })); renderExtraLoras('swap'); }
    if (patch.extra_lora_mode != null && Array.isArray(state.swap.extraLoras)) {
      state.swap.extraLoras.forEach(x => { if (x.mode === 'fold' || x.mode === 'auto') x.mode = patch.extra_lora_mode; });
      renderExtraLoras('swap');
    }
    if (patch.ref_tokens != null) document.getElementById('psRefTokens').value = patch.ref_tokens;
    if (patch.steps != null) document.getElementById('psSteps').value = patch.steps;
    if (patch.cfg != null) setOptVal('psCfg', patch.cfg);
    if (patch.sampler != null) setOptVal('psSampler', patch.sampler);
    if (patch.knots != null) setOptVal('psKnots', patch.knots);
    if (patch.shift != null) setOptVal('psShift', patch.shift);
    if (patch.step_cache != null) setOptVal('psStepCache', patch.step_cache);
    if (patch.spark_mode != null) setOptVal('psSpark', patch.spark_mode);
    if (patch.spectral != null) setOptVal('psSpectral', patch.spectral);
    if ('spark_tau' in patch) setOptVal('psTau', patch.spark_tau ?? '');
    if ('spark_warmup' in patch) setOptVal('psWarm', patch.spark_warmup ?? '');
    if ('spark_min_rows' in patch) setOptVal('psMinRows', patch.spark_min_rows ?? '');
    if (patch.window_mode != null) {
      document.getElementById('psWinMode').value = patch.window_mode;
      document.getElementById('psWinManualRow').classList.toggle('hidden', patch.window_mode !== 'manual');
    }
    if (patch.window_frames != null) document.getElementById('psWinF').value = patch.window_frames;
    if (patch.window_overlap != null) document.getElementById('psWinO').value = patch.window_overlap;
    if (patch.window_blend != null) { const wbEl = document.getElementById('psWinBlend'); if (wbEl) wbEl.value = patch.window_blend; }
    if (patch.aspect != null) syncSwapField('aspect', patch.aspect);
    if (patch.size != null) {
      const pair = _parseSizePairJs(patch.size, 2560);
      if (pair) { state.swap.customW = pair[0]; state.swap.customH = pair[1]; syncSwapField('aspect', 'custom'); }
    }
    if (patch.mp != null) syncSwapField('mp', patch.mp);
    if (patch.upscaler != null) syncChainedUpscale('swap', 'upscaler', patch.upscaler);
    if (patch.upscaler_scale != null) syncChainedUpscale('swap', 'scale', patch.upscaler_scale);
    if (patch.upscaler_quant != null) syncChainedUpscale('swap', 'quant', patch.upscaler_quant);
    if (patch.upscaler_detail != null) syncChainedUpscale('swap', 'detail', patch.upscaler_detail);
    if (patch.upscaler_interval != null) syncChainedUpscale('swap', 'interval', patch.upscaler_interval);
    if (patch.upscaler_color_fix != null) syncChainedUpscale('swap', 'colorFix', patch.upscaler_color_fix);
    if (patch.upscaler_tile != null) syncChainedUpscale('swap', 'tile', patch.upscaler_tile);
    if (patch.latent_upscaler != null) syncLatentUpscale('swap', 'latentUpscaler', patch.latent_upscaler);
    if (patch.latent_upscaler_mode != null) { setOptVal('psLuMode', patch.latent_upscaler_mode); syncLatentUpscale('swap', 'mode', patch.latent_upscaler_mode); }
    if (patch.latent_upscaler_s1 != null) { setOptVal('psLuS1', patch.latent_upscaler_s1 || ''); syncLatentUpscale('swap', 's1', patch.latent_upscaler_s1); }
    if (patch.latent_upscaler_s2 != null) { setOptVal('psLuS2', patch.latent_upscaler_s2 || ''); syncLatentUpscale('swap', 's2', patch.latent_upscaler_s2); }
    if ('latent_upscaler_split_sigma' in patch) { setOptVal('psLuSplitSigma', patch.latent_upscaler_split_sigma ?? ''); syncLatentUpscale('swap', 'splitSigma', patch.latent_upscaler_split_sigma ?? ''); }
    if (patch.latent_upscaler_denoise != null) { setOptVal('psLuDenoise', patch.latent_upscaler_denoise); syncLatentUpscale('swap', 'denoise', patch.latent_upscaler_denoise); }
    if (patch.latent_upscaler_size != null) { setOptVal('psLuSize', patch.latent_upscaler_size); syncLatentUpscale('swap', 'size', patch.latent_upscaler_size); }
    if (patch.latent_upscaler_spark_warmup != null) { setOptVal('psLuSparkWarmup', patch.latent_upscaler_spark_warmup ?? ''); syncLatentUpscale('swap', 'sparkWarmup', patch.latent_upscaler_spark_warmup ?? ''); }
    if (patch.latent_upscaler_scale != null) { setOptVal('psLuScaleSel', String(patch.latent_upscaler_scale)); syncLatentUpscale('swap', 'scaleSel', patch.latent_upscaler_scale); }
    if (patch.controlnet != null) syncControlField('swap', 'controlnet', patch.controlnet);
    if (patch.control_media != null && !patch.control_media) clearControlMedia('swap');
    if (Array.isArray(patch.dials)) { state.swap.dials = []; renderDialList('swap'); }
    if (patch.spark_reblock_reuse != null) syncSparkReblockReuse('swap', patch.spark_reblock_reuse);
    if (patch.extra_args != null) document.getElementById('psExtra').value = patch.extra_args;
  } else {
    if (patch.aspect != null) syncImgField('aspect', patch.aspect);
    if (patch.megapixels != null) syncImgField('mp', patch.megapixels);
    if (patch.mp != null) syncImgField('mp', patch.mp);
    if (patch.size != null) {
      const pair = _parseSizePairJs(patch.size, 6144);
      if (pair) { state.image.customW = pair[0]; state.image.customH = pair[1]; syncImgField('aspect', 'custom'); }
    }
    if (patch.checkpoint != null) document.getElementById('piCkpt').value = patch.checkpoint;
    if (patch.denoise != null) syncInpaintField('image', 'denoise', patch.denoise);
    if (patch.facefix != null) syncInpaintField('image', 'facefix', !!patch.facefix);
    if (patch.diff_diffusion != null) syncInpaintField('image', 'diffDiffusion', patch.diff_diffusion);
    refreshCompatibilitySelects();
    if (patch.lora != null) syncImgField('lora', patch.lora);
    if (Array.isArray(patch.extra_loras)) { state.image.extraLoras = patch.extra_loras.map(x => ({ ...x })); renderExtraLoras('image'); }
    if (patch.extra_lora_mode != null && Array.isArray(state.image.extraLoras)) {
      state.image.extraLoras.forEach(x => { if (x.mode === 'fold' || x.mode === 'auto') x.mode = patch.extra_lora_mode; });
      renderExtraLoras('image');
    }
    if (patch.steps != null) document.getElementById('piSteps').value = patch.steps;
    if (patch.cfg != null) document.getElementById('piCfg').value = patch.cfg;
    if (patch.spectral != null) setOptVal('piSpectral', patch.spectral);
    if (patch.sampler != null) setOptVal('piSampler', patch.sampler);
    if (patch.knots != null) setOptVal('piKnots', patch.knots);
    if (patch.dit_quant != null) setOptVal('piDitQuant', patch.dit_quant);
    if (patch.attn_quant != null) setOptVal('piAttnQuant', patch.attn_quant);
    if (patch.vae_dec_quant != null) setOptVal('piVaeDec', patch.vae_dec_quant);
    updateImgEngineBadge();
    if (patch.upscaler != null) syncChainedUpscale('image', 'upscaler', patch.upscaler);
    if (patch.upscaler_scale != null) syncChainedUpscale('image', 'scale', patch.upscaler_scale);
    if (patch.upscaler_quant != null) syncChainedUpscale('image', 'quant', patch.upscaler_quant);
    if (patch.upscaler_detail != null) syncChainedUpscale('image', 'detail', patch.upscaler_detail);
    if (patch.upscaler_interval != null) syncChainedUpscale('image', 'interval', patch.upscaler_interval);
    if (patch.upscaler_color_fix != null) syncChainedUpscale('image', 'colorFix', patch.upscaler_color_fix);
    if (patch.upscaler_tile != null) syncChainedUpscale('image', 'tile', patch.upscaler_tile);
    if (patch.extra_args != null) document.getElementById('piExtra').value = patch.extra_args;
  }
  if (!(task === 'video' && aiVidPromptFailed)) toast('已一键修复参数冲突');
  aiVidPromptFailed = false;
  schedulePreview(true);
}

function renderConflictsAndVram(plan) {
  lastPreviewPlan = plan;
  const out = document.getElementById('pCliOut');
  if (out && plan.cmd_display) out.textContent = plan.cmd_display;

  // Render VRAM bar identically in Beginner & Pro
  const vp = plan.vram_plan || {};
  const bar = document.getElementById(mode === 'beginner' ? 'bOomBar' : 'pOomBar');
  const txt = document.getElementById(mode === 'beginner' ? 'bOomTxt' : 'pOomTxt');
  const fix = document.getElementById(mode === 'beginner' ? 'bOomFix' : 'pOomFix');
  if (bar && txt) {
    bar.className = 'oom-bar' + (vp.level === 'err' ? ' err' : (vp.level === 'warn' ? ' warn' : ''));
    txt.textContent = vp.summary || '硬件就绪';
    // BASE-11 AC③：展示真实生效的显存策略（无策略时后端已给"全量显存调度 · 自动按阶段流式卸载"兜底）。
    // If the policy text is already inside the summary (legacy payloads duplicate it), hide the repeated line.
    const policyEl = document.getElementById(mode === 'beginner' ? 'bOomPolicy' : 'pOomPolicy');
    if (policyEl && policyEl.textContent !== undefined) {
      const policyRaw = String(vp.active_policy_summary || '').trim();
      const summaryRaw = String(vp.summary || '').trim();
      const policyCore = policyRaw.replace(/^生效显存策略[:：]\s*/, '');
      const policyDup = !policyRaw || policyRaw === summaryRaw || (!!policyCore && summaryRaw.includes(policyCore));
      policyEl.textContent = policyDup ? '' : policyRaw;
      if (policyEl.style) policyEl.style.display = policyDup ? 'none' : 'block';
    }
    if (fix) fix.classList.toggle('hidden', !(vp.commit_tight || vp.stream_floor_tight || (vp.level === 'warn' && vp.anti_wddm_triggered && task !== 'image')));
  }

  // Render L0-L6 conflicts in BOTH Beginner & Pro boxes
  const conflicts = plan.conflicts || [];
  applyFieldHighlights(conflicts);
  enforceManualFoolproofing();
  const box = document.getElementById(mode === 'beginner' ? 'bConflictBox' : 'pConflictBox');
  const otherBox = document.getElementById(mode === 'beginner' ? 'pConflictBox' : 'bConflictBox');
  if (otherBox) otherBox.classList.add('hidden');
  if (box) {
    if (!conflicts.length) {
      box.classList.add('hidden');
      box.innerHTML = '';
    } else {
      box.classList.remove('hidden');
      box.innerHTML = conflicts.map((c, idx) => {
        const cls = c.severity === 'error' ? 'err' : (c.severity === 'warn' ? 'warn' : 'info');
        const icon = c.severity === 'error' ? '⛔' : (c.severity === 'warn' ? '⚠' : 'ℹ');
        const hasFix = c.fix_label && c.fix_patch && Object.keys(c.fix_patch).length > 0;
        return `<div class="conflict-item ${cls}">
          <div class="conflict-msg">
            <span class="layer-tag mono">${esc(c.layer || 'L3')}</span>
            <span>${icon} ${esc(c.message)}</span>
          </div>
          ${hasFix ? `<button class="btn btn-sm" onclick="applyFixPatch(lastPreviewPlan.conflicts[${idx}].fix_patch)">${esc(c.fix_label)}</button>` : ''}
        </div>`;
      }).join('');
    }
  }
}

async function runLivePreview() {
  if (!appStatus) return;
  const seq = ++previewSeq;
  try {
    const plan = await apiJson('/api/preview-cmd', {
      method: 'POST',
      body: JSON.stringify({ task, mode, params: buildTaskPayload(false) })
    });
    if (seq !== previewSeq) return;
    renderConflictsAndVram(plan);
    renderModelReadiness(plan.readiness);
  } catch (err) {
    if (seq === previewSeq) renderModelReadiness({ready: false, reasons: ['模型检查暂不可用，请刷新后重试']});
  }
}

/* ================= PRE-FLIGHT CHECK MODAL & SUBMIT ================= */
let preflightPlan = null;

function openPreflightModal(plan) {
  preflightPlan = plan;
  const eff = plan.effective || {};
  const vp = plan.vram_plan || {};
  const conflicts = plan.conflicts || [];
  const hasErr = !!plan.has_errors;
  const hasFixable = conflicts.some(c => c.fix_patch && Object.keys(c.fix_patch).length > 0);

  document.getElementById('pfTitle').textContent = hasErr
    ? '⛔ 运行前最终参数检查：发现阻断冲突'
    : (plan.has_warnings ? '⚠ 运行前最终参数检查：发现风险 / 自动保护提醒' : '✅ 参数体检通过，可立即运行');
  document.getElementById('pfSub').textContent = hasErr
    ? '以下参数冲突会导致引擎报错、画质崩坏或严重降速，请先一键修复后再启动。'
    : (plan.has_warnings ? '未发现阻断性错误，但检测到性能/显存风险提示，建议一键优化或确认后继续。' : '所有 L0–L6 优先级规则与显存安全线已全部通过！');

  // Standalone upscale renders ONLY clean upscaler chips — no bogus DiT/LoRA/canvas/
  // single-pass/(串联) chips that only make sense for generation tasks.
  const chips = task === 'upscale'
    ? [
        ...(eff.gpu_count > 1 || eff.gpu_device > 0 ? [`GPU #${eff.gpu_device}`] : []),
        `独立超分: ${eff.upscaler || 'relayvsr'}`,
        ...(eff.scale ? [`${Number(eff.scale)}×`] : []),
        ...(eff.gpu_limit > 0 ? [`GPU上限: ${eff.gpu_limit}%`] : []),
        eff.vram_budget ? `按块流式: ${eff.vram_budget}` : '全块常驻',
      ]
    : [
        ...(eff.gpu_count > 1 || eff.gpu_device > 0 ? [`GPU #${eff.gpu_device}`] : []),
        ...(eff.swap_engine === 'viggle_swap' ? ['Viggle Remake 换人 (6步)'] : (eff.swap_engine === 'viggle_edit' ? ['Viggle Remake 编辑 (6步)'] : [])),
        ...(eff.pins ? [`Pins: ${eff.pins}`] : []),
        ...(eff.attn_quant === 'fp4' ? ['Attn: FP4 (50系)'] : []),
        ...(eff.ref_cache && eff.ref_cache !== 'off' ? [`RefCache: ${eff.ref_cache}`] : []),
        `底座: ${eff.checkpoint || 'auto'}`,
        `LoRA: ${eff.lora || 'none'}`,
        `画布: ${eff.size || '-'} · ${eff.frames || 1}f`,
        `步数: ${eff.step_desc || plan.step_desc || '自动步'}`,
        ...(eff.video_submode === 'shots' && eff.shots_count ? [`故事板连拍: ${eff.shots_count} 镜`] : []),
        ...((eff.refmods || []).length ? [`RefMod: ${eff.refmods.length}`] : []),
        ...(eff.gpu_limit > 0 ? [`GPU上限: ${eff.gpu_limit}%`] : []),
        eff.use_window ? `分窗: ${eff.actual_windows || 2}窗 (${eff.window_frames}/${eff.window_overlap}f)` : '单次整段直出',
        eff.vram_budget ? `按块流式: ${eff.vram_budget}` : '全块常驻',
        ...(eff.upscaler && eff.upscaler !== 'off'
          ? [`超分: ${eff.upscaler_family === 'relayvsr' ? 'RelayVSR' : 'SeedVR2'} (串联)`]
          : []),
      ];
  document.getElementById('pfSnap').innerHTML = chips.map(t => `<span class="pf-chip">${esc(t)}</span>`).join('');

  const listEl = document.getElementById('pfList');
  if (!conflicts.length) {
    listEl.innerHTML = `<div class="conflict-item info"><div class="conflict-msg"><span class="layer-tag mono">OK</span><span>✅ 全部参数无冲突，已通过实时显存体检。</span></div></div>`;
  } else {
    listEl.innerHTML = conflicts.map((c, idx) => {
      const cls = c.severity === 'error' ? 'err' : (c.severity === 'warn' ? 'warn' : 'info');
      const icon = c.severity === 'error' ? '⛔' : (c.severity === 'warn' ? '⚠' : 'ℹ');
      const hasFix = c.fix_label && c.fix_patch && Object.keys(c.fix_patch).length > 0;
      return `<div class="conflict-item ${cls}">
        <div class="conflict-msg"><span class="layer-tag mono">${esc(c.layer || 'L3')}</span><span>${icon} ${esc(c.message)}</span></div>
        ${hasFix ? `<button class="btn btn-sm" onclick="preflightFixOne(${idx})">${esc(c.fix_label)}</button>` : ''}
      </div>`;
    }).join('');
  }

  const pfBar = document.getElementById('pfVramBar');
  pfBar.className = 'oom-bar' + (vp.level === 'err' ? ' err' : (vp.level === 'warn' ? ' warn' : ''));
  document.getElementById('pfVramTxt').textContent = vp.summary || '硬件就绪';

  document.getElementById('pfBtnFixAll').classList.toggle('hidden', !hasFixable);
  const btnProceed = document.getElementById('pfBtnProceed');
  btnProceed.classList.toggle('hidden', hasErr);
  btnProceed.textContent = plan.has_warnings ? '知晓风险，继续运行' : '立即开始运行';

  openModal('preflightModal');
}

async function preflightRecheck() {
  const pre = await apiJson('/api/preview-cmd', {
    method: 'POST',
    body: JSON.stringify({ task, mode, fresh: true, params: buildTaskPayload(false) })
  });
  renderConflictsAndVram(pre);
  openPreflightModal(pre);
}

async function preflightFixOne(idx) {
  const patch = preflightPlan?.conflicts?.[idx]?.fix_patch;
  if (!patch) return;
  await applyFixPatch(patch);
  await preflightRecheck();
}

async function preflightFixAll() {
  const conflicts = preflightPlan?.conflicts || [];
  let applied = 0;
  for (const c of conflicts) {
    if (c.fix_patch && Object.keys(c.fix_patch).length > 0) {
      await applyFixPatch(c.fix_patch);
      applied++;
    }
  }
  if (applied) await preflightRecheck();
}

function confirmPreflightRun() {
  closeModal('preflightModal');
  submitGeneration(true, pendingQueueMode);
}

async function submitGeneration(skipWarningConfirm = false, queueMode = false) {
  if (_submittingGen) return;
  if (!modelReadiness?.ready) return toast(modelReadiness?.reasons?.[0] || '正在检查当前模式的模型');
  _submittingGen = true;
  pendingQueueMode = !!queueMode;
  try {
    if (task === 'swap') {
      if ((!state.swap.rolePath && !(state.swap.refmods || []).length) || !state.swap.vidPath) {
        if (mode === 'pro') expandStep('ps-2');
        return toast(state.swap.engine === 'viggle_edit' ? '请先上传编辑参考图和待编辑原视频' : '请先上传角色参考图和原动作视频');
      }
      if (state.swap.engine === 'viggle_edit' && !state.swap.customPrompt.trim()) {
        if (mode === 'pro') expandStep('ps-2');
        return toast('请输入视频编辑指令');
      }
    }
    if (task === 'upscale') {
      if (!state.upscale.inputPath) {
        if (mode === 'pro') expandStep('pu-1');
        return toast('请先选择或拖入要超分的视频或图片文件');
      }
    }
    if (task === 'video') {
      const vsub = state.video.submode || 'standard';
      if (vsub === 'fl2va' && !state.video.firstPath && !state.video.lastPath) {
        if (mode === 'pro') expandStep('pv-2');
        return toast('首尾帧模式请至少上传起始首帧或结束尾帧图');
      }
      if (vsub === 'multiref' && !(state.video.multiItems || []).length && !(state.video.refmods || []).length) {
        if (mode === 'pro') expandStep('pv-2');
        return toast('多参合拍模式请先添加至少 1 个参考素材或 RefMod');
      }
      if (vsub === 'inpaint') {
        if (!state.video.canvasPath) {
          if (mode === 'pro') expandStep('pv-2');
          return toast('局部重绘模式请先上传原视频底板 (--canvas)');
        }
        if (state.video.facefix && !state.video.maskPath) {
          if (mode === 'pro') expandStep('pv-2');
          return toast('开启局部精修 (--facefix) 请同时上传黑白遮罩 (--mask)');
        }
      }
      if (vsub === 'shots') {
        const hasShot = (state.video.shots || []).some(s => (s.prompt || '').trim());
        if (!hasShot) {
          if (mode === 'pro') expandStep('pv-2');
          return toast('请至少填写第 1 镜的分镜提示词');
        }
      } else if (!state.video.prompt.trim()) {
        if (mode === 'pro') expandStep('pv-2');
        return toast('请先输入画面与声音描述');
      }
    }
    if (task === 'image') {
      if (state.image.submode === 'inpaint') {
        if (!state.image.canvasPath) {
          if (mode === 'pro') expandStep('pi-2');
          return toast('局部重绘模式请先上传待修改底图 (--canvas)');
        }
        if (state.image.facefix && !state.image.maskPath) {
          if (mode === 'pro') expandStep('pi-2');
          return toast('开启 --facefix 局部精修请先上传黑白遮罩 (--mask)');
        }
      }
      if (!(state.image.submode === 'inpaint' && state.image.facefix) && !state.image.prompt.trim()) {
        if (mode === 'pro') expandStep('pi-2');
        return toast('请先输入生图提示词');
      }
    }

    // Mandatory fresh pre-flight parameter & real-time VRAM check before EVERY launch!
    const pre = await apiJson('/api/preview-cmd', {
      method: 'POST',
      body: JSON.stringify({ task, mode, fresh: true, params: buildTaskPayload(false) })
    });
    renderConflictsAndVram(pre);

    if (pre.has_errors || (pre.has_warnings && !skipWarningConfirm)) {
      openPreflightModal(pre);
      return;
    }

    const wasBusy = !!(queueSnap?.active || appStatus?.task?.running || (!queueSnap?.paused && (queueSnap?.pending_count || 0) > 0));
    let res;
    if (task === 'swap') {
      res = await apiJson('/api/generate/swap', { method: 'POST', body: JSON.stringify(buildTaskPayload(true)) });
    } else if (task === 'video') {
      res = await apiJson('/api/generate/video', { method: 'POST', body: JSON.stringify(buildTaskPayload(true)) });
    } else if (task === 'upscale') {
      res = await apiJson('/api/generate/upscale', { method: 'POST', body: JSON.stringify(buildTaskPayload(true)) });
    } else {
      res = await apiJson('/api/generate/image', { method: 'POST', body: JSON.stringify(buildTaskPayload(true)) });
    }
    if (res?.queue) applyQueueSnapshot(res.queue);
    loadPromptBank();
    if (!sseSource) startTaskWatch(wasBusy);
    const added = Number(res?.queued || 1);
    if (added > 1 || queueMode || wasBusy) {
      toast(`已加入批量队列（新增 ${added} 项，队列共 ${res?.queue?.total_queued || added} 项）`);
    }
  } catch (err) {
    toast(err.message);
  } finally {
    _submittingGen = false;
  }
}

function showRunningTask(t) {
  document.getElementById('taskBanner').classList.remove('hidden');
  document.getElementById('taskSpin').classList.remove('hidden');
  document.getElementById('btnCancelTask').classList.remove('hidden');
  document.getElementById('btnDismissTask').classList.add('hidden');
  document.getElementById('taskTitle').textContent = t.title || '任务执行中';
  document.getElementById('taskProg').textContent = I18n.taskText(t.progress_text) || '正在启动...';
}

/* ================= ANSI TRUECOLOR HUD RENDERER ================= */
const ANSI_16 = [
  '#1e293b', '#ef4444', '#22c55e', '#eab308', '#3b82f6', '#a855f7', '#06b6d4', '#e2e8f0',
  '#64748b', '#f87171', '#4ade80', '#facc15', '#60a5fa', '#c084fc', '#22d3ee', '#ffffff'
];

function ansi256ToCss(n) {
  if (n < 16) return ANSI_16[n] || '#e2e8f0';
  if (n >= 232) {
    const v = 8 + (n - 232) * 10;
    return `rgb(${v},${v},${v})`;
  }
  const idx = n - 16;
  const r = Math.floor(idx / 36), g = Math.floor((idx % 36) / 6), b = idx % 6;
  const cv = x => (x === 0 ? 0 : 55 + x * 40);
  return `rgb(${cv(r)},${cv(g)},${cv(b)})`;
}

function ansiToHtml(raw) {
  const s = String(raw ?? '').replace(/\x1b\[[0-9;?]*[A-Za-ln-z]/g, '');
  const re = /\x1b\[([0-9;]*)m/g;
  let out = '';
  let last = 0;
  let fg = '', bg = '', bold = false, dim = false;
  function emitSpan(text) {
    if (!text) return;
    const escaped = esc(text);
    const styles = [];
    if (fg) styles.push(`color:${fg}`);
    if (bg) styles.push(`background:${bg}`);
    if (bold) styles.push('font-weight:700');
    if (dim) styles.push('opacity:0.72');
    out += styles.length ? `<span style="${styles.join(';')}">${escaped}</span>` : escaped;
  }
  let m;
  while ((m = re.exec(s)) !== null) {
    if (m.index > last) emitSpan(s.slice(last, m.index));
    last = re.lastIndex;
    const parts = (m[1] === '' ? ['0'] : m[1].split(';')).map(x => parseInt(x || '0', 10));
    for (let i = 0; i < parts.length; i++) {
      const c = parts[i];
      if (c === 0) { fg = ''; bg = ''; bold = false; dim = false; }
      else if (c === 1) bold = true;
      else if (c === 2) dim = true;
      else if (c === 22) { bold = false; dim = false; }
      else if (c === 39) fg = '';
      else if (c === 49) bg = '';
      else if (c >= 30 && c <= 37) fg = ANSI_16[c - 30];
      else if (c >= 90 && c <= 97) fg = ANSI_16[c - 90 + 8];
      else if (c >= 40 && c <= 47) bg = ANSI_16[c - 40];
      else if (c >= 100 && c <= 107) bg = ANSI_16[c - 100 + 8];
      else if (c === 38 && parts[i + 1] === 2 && i + 4 < parts.length) {
        fg = `rgb(${parts[i + 2]},${parts[i + 3]},${parts[i + 4]})`; i += 4;
      } else if (c === 48 && parts[i + 1] === 2 && i + 4 < parts.length) {
        bg = `rgb(${parts[i + 2]},${parts[i + 3]},${parts[i + 4]})`; i += 4;
      } else if (c === 38 && parts[i + 1] === 5 && i + 2 < parts.length) {
        fg = ansi256ToCss(parts[i + 2]); i += 2;
      } else if (c === 48 && parts[i + 1] === 5 && i + 2 < parts.length) {
        bg = ansi256ToCss(parts[i + 2]); i += 2;
      }
    }
  }
  if (last < s.length) emitSpan(s.slice(last));
  return out;
}

let userCollapsedLog = false;

function renderTelaHud(lines) {
  const hp = document.getElementById('hudPre');
  if (!hp) return;
  if (!lines || !lines.length) {
    hp.innerHTML = '';
    hp.classList.add('hidden');
    return;
  }
  hp.innerHTML = lines.map(ln => ansiToHtml(ln)).join('\n');
  hp.classList.remove('hidden');
  const lp = document.getElementById('logPanel');
  if (lp && lp.classList.contains('hidden') && !userCollapsedLog) {
    lp.classList.remove('hidden');
    syncToggleLogBtn();
    if (logAutoScroll) scrollTermToBottom(true);
  }
}

function renderTelaHudStatus(rawLine) {
  const stEl = document.getElementById('hudStatusBar');
  if (!stEl) return;
  if (!rawLine || !String(rawLine).trim()) {
    stEl.innerHTML = '';
    stEl.classList.add('hidden');
    return;
  }
  stEl.innerHTML = ansiToHtml(rawLine);
  stEl.classList.remove('hidden');
  const lp = document.getElementById('logPanel');
  if (lp && lp.classList.contains('hidden') && !userCollapsedLog) {
    lp.classList.remove('hidden');
    syncToggleLogBtn();
    if (logAutoScroll) scrollTermToBottom(true);
  }
}

function syncScrollBottomBtn() {
  const btn = document.getElementById('btnScrollLogBottom');
  const lp = document.getElementById('logPanel');
  const tb = document.getElementById('termBox');
  if (!btn) return;
  const visible = !!(lp && !lp.classList?.contains('hidden') && tb && tb.clientHeight > 0);
  const hasOverflow = !!(tb && tb.scrollHeight > tb.clientHeight + 24);
  btn.classList?.toggle('hidden', logAutoScroll || !visible || !hasOverflow);
}

function _applyTermBottomScrollNow() {
  const tb = document.getElementById('termBox');
  const lp = document.getElementById('logPanel');
  if (!tb || !lp || lp.classList?.contains('hidden') || !(tb.clientHeight > 0)) {
    syncScrollBottomBtn();
    return;
  }
  if (!logAutoScroll) {
    syncScrollBottomBtn();
    return;
  }
  _logProgrammaticScroll = true;
  if (_logProgTimer) clearTimeout(_logProgTimer);
  tb.scrollTop = tb.scrollHeight;
  _logProgTimer = setTimeout(() => { _logProgrammaticScroll = false; }, 60);
  syncScrollBottomBtn();
}

function scrollTermToBottom(force = false) {
  if (force) logAutoScroll = true;
  if (!logAutoScroll) {
    syncScrollBottomBtn();
    return;
  }
  if (typeof requestAnimationFrame === 'function') {
    if (_logScrollRaf) return;
    _logScrollRaf = requestAnimationFrame(() => {
      _logScrollRaf = 0;
      _applyTermBottomScrollNow();
    });
  } else {
    _applyTermBottomScrollNow();
  }
}

function jumpLogToBottom() {
  scrollTermToBottom(true);
}

function bindTermScrollListener() {
  const tb = document.getElementById('termBox');
  if (!tb || typeof tb.addEventListener !== 'function' || tb._scrollBound) return;
  tb._scrollBound = true;
  tb.addEventListener('scroll', () => {
    const lp = document.getElementById('logPanel');
    if (!lp || lp.classList?.contains('hidden') || !(tb.clientHeight > 0)) return;
    const dist = tb.scrollHeight - tb.scrollTop - tb.clientHeight;
    if (_logProgrammaticScroll) {
      if (dist <= 36) return;
      _logProgrammaticScroll = false;
    }
    logAutoScroll = dist <= 24;
    syncScrollBottomBtn();
  }, { passive: true });
}

// P2-8: batch log line inserts per frame / 80ms so one DOM mutation triggers one observer/translate pass.
let _pendingTermFmt = [];
let _termFlushRaf = 0;
let _termFlushTimer = 0;
function resetTermLines() {
  taskLogText = '';
  taskLogRawLines = [];
  _pendingTermFmt = [];
  if (_termFlushRaf && typeof cancelAnimationFrame === 'function') {
    cancelAnimationFrame(_termFlushRaf);
  }
  _termFlushRaf = 0;
  if (_termFlushTimer) clearTimeout(_termFlushTimer);
  _termFlushTimer = 0;
  logAutoScroll = true;
  _logProgrammaticScroll = false;
  if (_logScrollRaf && typeof cancelAnimationFrame === 'function') {
    cancelAnimationFrame(_logScrollRaf);
    _logScrollRaf = 0;
  }
  const tb = document.getElementById('termBox');
  if (tb) tb.textContent = '';
  syncScrollBottomBtn();
}
function _flushTermLines() {
  if (_termFlushRaf && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(_termFlushRaf);
  _termFlushRaf = 0;
  if (_termFlushTimer) clearTimeout(_termFlushTimer);
  _termFlushTimer = 0;
  if (!_pendingTermFmt.length) return;
  const batch = _pendingTermFmt;
  _pendingTermFmt = [];
  const tb = document.getElementById('termBox');
  if (!tb) return;
  if (typeof document.createElement === 'function' && typeof tb.appendChild === 'function') {
    const frag = typeof document.createDocumentFragment === 'function' ? document.createDocumentFragment() : null;
    for (const fmt of batch) {
      const span = document.createElement('span');
      span.className = 'term-ln';
      span.textContent = fmt + '\n';
      (frag || tb).appendChild(span);
    }
    if (frag) tb.appendChild(frag);
    const cap = logAutoScroll ? MAX_TERM_LINES : (MAX_TERM_LINES + 500);
    while (tb.childNodes && tb.childNodes.length > cap) {
      tb.removeChild(tb.firstChild);
    }
  } else {
    taskLogText = taskLogRawLines.map(_formatTermLine).join('\n') + '\n';
    tb.textContent = taskLogText;
  }
  if (logAutoScroll) scrollTermToBottom(false);
  else syncScrollBottomBtn();
}
function _scheduleTermFlush() {
  if (_termFlushRaf || _termFlushTimer) return;
  if (typeof requestAnimationFrame === 'function') {
    _termFlushRaf = requestAnimationFrame(() => {
      _termFlushRaf = 0;
      _flushTermLines();
    });
  }
  // Hidden tabs pause rAF; the 80ms timer still flushes logs to the DOM.
  _termFlushTimer = setTimeout(() => {
    _termFlushTimer = 0;
    _flushTermLines();
  }, 80);
}

function _formatTermLine(rawLine) {
  const s = String(rawLine ?? '');
  return /\[(?:PROMPT UTF-8|CMD|ENV)\]/.test(s) ? I18n.protect(s) : s;
}

function appendTermLine(rawLine) {
  const tb = document.getElementById('termBox');
  if (!tb) return;
  const raw = String(rawLine ?? '');
  taskLogRawLines.push(raw);
  if (taskLogRawLines.length > MAX_TERM_LINES) {
    taskLogRawLines.splice(0, taskLogRawLines.length - MAX_TERM_LINES);
  }
  _pendingTermFmt.push(_formatTermLine(raw));
  if (typeof requestAnimationFrame === 'function') _scheduleTermFlush();
  else _flushTermLines();
}

function renderAllTermLines(lines) {
  resetTermLines();
  const tb = document.getElementById('termBox');
  if (!tb) return;
  const sliced = (lines || []).slice(-MAX_TERM_LINES);
  taskLogRawLines = sliced.map(ln => String(ln ?? ''));
  if (typeof document.createElement === 'function' && typeof tb.appendChild === 'function') {
    const frag = typeof document.createDocumentFragment === 'function' ? document.createDocumentFragment() : null;
    for (const ln of taskLogRawLines) {
      const span = document.createElement('span');
      span.className = 'term-ln';
      span.textContent = _formatTermLine(ln) + '\n';
      (frag || tb).appendChild(span);
    }
    if (frag) tb.appendChild(frag);
  } else {
    taskLogText = taskLogRawLines.map(_formatTermLine).join('\n') + (taskLogRawLines.length ? '\n' : '');
    tb.textContent = taskLogText;
  }
  scrollTermToBottom(true);
}

function syncToggleLogBtn() {
  const lp = document.getElementById('logPanel');
  const label = lp && lp.classList.contains('hidden') ? '展开日志' : '收起日志';
  // v0.5.0 / REQ-F: keep task-banner button and persistent dock button labels in sync.
  for (const id of ['btnToggleLog', 'btnDockToggleLog']) {
    const btn = document.getElementById(id);
    if (btn) btn.textContent = label;
  }
  syncScrollBottomBtn();
}

const downloadStateLabels = {
  pending: '未开始', downloading: '下载中', verifying: '校验并入库中',
  installed: '已入库', failed: '失败', cancelled: '已取消'
};
let modelDownloadTask = null;

function downloadTaskSummary(st) {
  const items = st?.download_items || [];
  if (!items.length) return '';
  const done = items.filter(item => item.state === 'installed').length;
  const active = items.find(item => ['downloading', 'verifying'].includes(item.state));
  const failed = items.find(item => ['failed', 'cancelled'].includes(item.state));
  const pending = items.filter(item => item.state === 'pending').length;
  const pct = active?.state === 'downloading' ? /(?:^|:\s*)(\d{1,3})%/.exec(st.progress_text || '')?.[1] : '';
  const current = active || failed;
  const detail = current ? ` · ${downloadStateLabels[current.state]}${pct ? ' ' + pct + '%' : ''}：${current.name}${active?.source ? '（' + active.source + '）' : ''}` : '';
  return `已入库 ${done}/${items.length}${detail}${!st.running && pending ? ' · ' + pending + ' 项未开始' : ''}`;
}

function renderDownloadSummary(st) {
  const summary = document.getElementById('mgrDownloadSummary');
  if (!summary) return;
  const text = downloadTaskSummary(st);
  summary.textContent = text;
  summary.classList.toggle('hidden', !text);
}

function startTaskWatch(resume = false) {
  bindTermScrollListener();
  userCollapsedLog = false;
  resetTermLines();
  renderTelaHud([]);
  renderTelaHudStatus('');
  syncToggleLogBtn();
  if (!resume) showRunningTask({ title: '正在启动任务...', progress_text: '' });

  // Tauri 适配点 #3：EventSource -> listen('tela://event')，ev.payload 直接即 SSE msg。
  if (sseSource) { sseSource.close(); sseSource = null; }
  // sseSource 兼容垫片：保留 .close() 语义，供本函数后续所有 sseSource.close()/!sseSource 判断复用。
  let _unlisten = null;
  let _closed = false;
  sseSource = { close() { _closed = true; if (_unlisten) { try { _unlisten(); } catch {} _unlisten = null; } } };
  const _applyTelaMsg = (msg) => {
    try {
      if (!msg || typeof msg !== 'object') return;
      if (msg.queue_updated && msg.queue) {
        applyQueueSnapshot(msg.queue);
      }
      if (Array.isArray(msg.system_tasks)) {
        const items = msg.system_tasks;
        const titleEl = document.getElementById('taskTitle');
        const progEl = document.getElementById('taskProg');
        if (items.length && titleEl && progEl) {
          const primary = items[0];
          titleEl.textContent = items.length > 1
            ? `${primary.title || '系统任务'} · 另有 ${items.length - 1} 项后台任务`
            : (primary.title || '系统任务');
          progEl.textContent = items.length > 1
            ? items.map(t => `${_kindBadgeLabel(t.kind || t.type)} ${t.progress_text || '执行中'}`).join(' · ')
            : (primary.progress_text || '执行中');
        } else if (!items.length && titleEl) {
          titleEl.textContent = '任务已结束';
        }
      }
      // R7-05 / P-7-2: refresh gallery when backend reports thumb queue drained/updated.
      if (msg.gallery_thumbs_updated === true) {
        refreshGallerySafe().catch(() => {});
      }
      // 启动/手动在线拉取模型清单完成后刷新状态与模型库弹窗。
      if (msg.model_catalog_updated === true) {
        loadStatus().then(() => {
          if (document.getElementById('modelsModal')?.classList.contains('open')) {
            try { renderModelManager(); } catch {}
          }
        }).catch(() => {});
      }
      // Q5: refresh detection status after environment fixes complete.
      if (msg.env_changed === true) {
        loadStatus().catch(() => {});
        refreshSourceProbe(true).catch(() => {});
        if (window.__engineStartupChecked) {
          fetchEngineStatus(false).then((st) => {
            if (!st) return;
            if (document.getElementById('engineModal')?.classList.contains('open')) renderEngineModal();
            if (document.getElementById('updateModal')?.classList.contains('open')) renderUpdateModal();
          }).catch(() => {});
        }
      }
      if (msg.queue_event === 'start') {
        resetTermLines();
        renderTelaHud([]);
        renderTelaHudStatus('');
        showRunningTask({ title: msg.title || '任务执行中', progress_text: '正在启动...' });
      }
      if (msg.clear_hud) { renderTelaHud([]); renderTelaHudStatus(''); }
      if (msg.hud_lines) { renderTelaHud(msg.hud_lines); }
      if (Object.prototype.hasOwnProperty.call(msg, 'hud_status')) { renderTelaHudStatus(msg.hud_status); }
      if (msg.line) {
        appendTermLine(msg.line);
      }
    } catch {}
  };
  // 450 行回放：冷订阅时先补齐历史日志与 HUD 帧（等价原 SSE 连接瞬间的回放）。
  apiJson('/api/logs/stream').then((replay) => {
    if (_closed) return;
    const events = replay?.replay || [];
    for (const ev of events) _applyTelaMsg(ev);
  }).catch(() => {});
  const listenFn = window.__TAURI__?.event?.listen || window.__TAURI__?.listen;
  if (typeof listenFn === 'function') {
    listenFn('tela://event', (ev) => { _applyTelaMsg(ev?.payload); })
      .then((unlisten) => { if (_closed) unlisten(); else _unlisten = unlisten; })
      .catch(() => {});
  }

  clearInterval(taskPollTimer);
  taskPollTimer = null;
  let polling = false;
  let lastInstalledCount = -1;
  let missedPolls = 0;
  let taskPollStopped = false;
  let lastPollAt = 0;
  // P-6: adaptive polling — 1.5s with SSE / 800ms fallback while visible, throttled to 6s while
  // document.hidden, and an immediate refresh when the window becomes visible again.
  const sseCovered = typeof listenFn === 'function';
  const BASE_POLL_MS = sseCovered ? 1500 : 800;
  _taskPollWake = () => {
    if (polling || taskPollStopped || _closed) return;
    lastPollAt = Date.now();
    pollTaskOnce();
  };
  const pollTaskOnce = async () => {
    if (polling) return;
    polling = true;
    try {
      const st = await apiJson('/api/task');
      missedPolls = 0;
      if (st.queue) applyQueueSnapshot(st.queue);
      const sysTasks = Array.isArray(st.system_tasks) ? st.system_tasks : [];
      const isDownload = st.task_type === 'download';
      const downloadText = isDownload ? downloadTaskSummary(st) : '';
      const progText = downloadText || I18n.taskText(st.progress_text) || '';
      if (sysTasks.length > 1) {
        document.getElementById('taskTitle').textContent = `${st.title || '系统任务'} · 另有 ${sysTasks.length - 1} 项后台任务`;
        document.getElementById('taskProg').textContent = sysTasks
          .map(t => `${_kindBadgeLabel(t.kind || t.type)} ${t.progress_text || '执行中'}`).join(' · ');
      } else {
        document.getElementById('taskTitle').textContent = st.title || '任务执行中';
        document.getElementById('taskProg').textContent = progText;
      }
      if (isDownload) {
        modelDownloadTask = st;
        renderDownloadSummary(st);
        const completed = (st.download_items || []).filter(item => item.state === 'installed').length;
        if (completed !== lastInstalledCount || !st.running) {
          lastInstalledCount = completed;
          await loadStatus();
        }
        if (document.getElementById('modelsModal')?.classList.contains('open')) renderModelManager();
      }
      if (!st.running) {
        // FFmpeg 方案 B 守卫：补齐 POST 在途（请求尚未抵达后端 / system_busy 尚未置位）
        // 时 /api/task 可能短暂上报 running=false，此时不得拆任务条，等 POST finally 清守卫。
        if (ffmpegFixPending) return;
        const hasActive = !!(st.queue && st.queue.active);
        const moreQueued = !!(st.queue && !st.queue.paused && (hasActive || st.queue.pending_count > 0));
        if (moreQueued) return;
        taskPollStopped = true;
        clearInterval(taskPollTimer);
        taskPollTimer = null;
        _taskPollWake = null;
        if (sseSource) { sseSource.close(); sseSource = null; }
        if (appStatus?.task) appStatus.task.running = false;
        const isPausedWaiting = !!(st.queue && st.queue.paused && (st.queue.pending_count || 0) > 0);
        if (isPausedWaiting) {
          document.getElementById('taskSpin').classList.add('hidden');
          document.getElementById('btnCancelTask').classList.add('hidden');
          document.getElementById('btnDismissTask').classList.remove('hidden');
          document.getElementById('taskTitle').textContent = `⏸ 批量队列已暂停（${st.queue.pending_count} 项待执行）`;
          document.getElementById('taskProg').textContent = '请在右上角「任务队列」恢复队列继续执行';
          if (document.getElementById('taskDrawerModal')?.classList.contains('open')) loadHistoryList();
          return;
        }
        // B02: never consume a stale last_result from a previous task on failure/cancel.
        const lastError = String(st.last_error || '').trim();
        const lastRes = st.last_result || null;
        const didFinishMedia = !lastError && !!(lastRes && ['swap', 'video', 'image', 'upscale'].includes(lastRes.kind));
        if (didFinishMedia) {
          if (st.last_result.kind === 'video') {
            if (pendingSingleShotIdx >= 0 && Array.isArray(state.video.shots) && state.video.shots[pendingSingleShotIdx]) {
              const targetSh = state.video.shots[pendingSingleShotIdx];
              targetSh.clip_path = st.last_result.path || '';
              targetSh.clip_rel = _bucketRel('video', st.last_result.rel || st.last_result.output_rel || st.last_result.name || '');
              targetSh.clip_url = st.last_result.url || '';
              targetSh.clip_name = st.last_result.name || '';
              pendingSingleShotIdx = -1;
              renderShotCards();
            } else if (Array.isArray(st.last_result.split_clips) && st.last_result.split_clips.length && Array.isArray(state.video.shots)) {
              st.last_result.split_clips.forEach(sc => {
                const targetSh = state.video.shots[Number(sc.shot_index || 0) - 1];
                if (targetSh) {
                  targetSh.clip_path = sc.path || '';
                  targetSh.clip_rel = _bucketRel('video', sc.rel || sc.name || '');
                  targetSh.clip_url = sc.url || '';
                  targetSh.clip_name = sc.name || '';
                }
              });
              renderShotCards();
            }
          }
          await refreshGallerySafe();
          const resKind = st.last_result.kind || task;
          const found = _matchGalleryResult(
            resKind,
            st.last_result.rel || st.last_result.output_rel || st.last_result.name || '',
            st.last_result.name || '',
            st.last_result.path || st.last_result.output_path || ''
          ) || Object.assign({ meta: {} }, st.last_result, { kind: resKind });
          if (found && (!found.kind || found.kind === task)) {
            activeStageItem = found;
            renderActiveStage();
            renderGallery();
          }
        } else if (Number(st.queue?.completion_seq || 0) > 0) {
          await refreshGallerySafe();
        }
        if (document.getElementById('taskDrawerModal')?.classList.contains('open')) {
          loadHistoryList();
        }
        document.getElementById('taskSpin').classList.add('hidden');
        document.getElementById('btnCancelTask').classList.add('hidden');
        document.getElementById('btnDismissTask').classList.remove('hidden');

        if (lastError) {
          pendingShotRefmodAttach = null;
          pendingSingleShotIdx = -1;
          document.getElementById('taskTitle').textContent = '❌ ' + lastError;
          document.getElementById('taskProg').textContent = downloadText || (st.elapsed_text ? `总耗时 ${st.elapsed_text} · 已中止` : '');
          document.getElementById('logPanel').classList.remove('hidden');
          userCollapsedLog = false;
          syncToggleLogBtn();
          scrollTermToBottom(true);
          toast(lastError);
        } else {
          document.getElementById('taskTitle').textContent = '✅ 任务完成：' + st.title;
          document.getElementById('taskProg').textContent = downloadText || (st.elapsed_text ? `总耗时 ${st.elapsed_text}` : '');
          toast(st.elapsed_text ? `任务已完成 · 总耗时 ${st.elapsed_text}` : '任务已完成');
          document.getElementById('logPanel')?.classList.add('hidden');
          userCollapsedLog = true;
          syncToggleLogBtn();
          // v0.5.0: self-update removed; update-kind results use the generic status refresh branch.
          if (!isDownload && !(st.last_result && ['swap', 'video', 'image', 'upscale', 'update'].includes(st.last_result.kind))) {
            await loadStatus();
            if (st.last_result?.refmod_name && pendingShotRefmodAttach) {
              const targetIdx = pendingShotRefmodAttach.shotIdx;
              const targetShot = (state.video.shots || [])[targetIdx];
              pendingShotRefmodAttach = null;
              if (targetShot) {
                const curList = Array.isArray(targetShot.refmod) ? [...targetShot.refmod] : (targetShot.refmod ? [String(targetShot.refmod)] : []);
                if (!curList.some(x => _parseShotRefmodItem(x).name === st.last_result.refmod_name)) {
                  curList.push(st.last_result.refmod_name);
                }
                targetShot.refmod = curList;
                setShotsMode('refmod', { silent: true });
                schedulePreview(true);
                toast(`RefMod (${st.last_result.refmod_name}) 已编译并自动挂入镜头 ${targetIdx + 1}`);
              }
            } else {
              pendingShotRefmodAttach = null;
            }
            if (document.getElementById('modelsModal').classList.contains('open')) renderModelManager();
          }
        }
      }
    } catch {
      missedPolls += 1;
      if (missedPolls >= 3) {
        const lastProgress = downloadTaskSummary(modelDownloadTask);
        document.getElementById('taskProg').textContent = '暂时无法刷新任务状态' + (lastProgress ? ' · ' + lastProgress : '');
      }
    } finally {
      polling = false;
    }
  };
  if (typeof document !== 'undefined' && document.addEventListener && !window._taskPollVisibilityBound) {
    window._taskPollVisibilityBound = true;
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden && typeof _taskPollWake === 'function') {
        try { _taskPollWake(); } catch {}
      }
    });
  }
  taskPollTimer = setInterval(() => {
    if (taskPollStopped || _closed) return;
    const gap = document.hidden ? 6000 : BASE_POLL_MS;
    if (Date.now() - lastPollAt < gap - 50) return;
    lastPollAt = Date.now();
    return pollTaskOnce();
  }, BASE_POLL_MS);
}

function toggleLogBox() {
  const p = document.getElementById('logPanel');
  const h = p.classList.toggle('hidden');
  userCollapsedLog = h;
  syncToggleLogBtn();
  if (!h) {
    bindTermScrollListener();
    if (logAutoScroll) scrollTermToBottom(true);
    else syncScrollBottomBtn();
  }
}
function dismissTaskBanner() {
  document.getElementById('taskBanner').classList.add('hidden');
}
async function openLastTaskLog() {
  try {
    bindTermScrollListener();
    const res = await apiJson('/api/logs/full');
    const lines = res.lines || [];
    if (!lines.length && !taskLogRawLines.length && !taskLogText.trim()) {
      return toast('本次运行暂无任务日志');
    }
    const banner = document.getElementById('taskBanner');
    if (banner) {
      if (banner.closest('#modelsModal')) document.querySelector('.topbar').after(banner);
      banner.classList.remove('hidden');
    }
    const st = await apiJson('/api/task').catch(() => null);
    if (st && !st.running) {
      document.getElementById('taskSpin')?.classList.add('hidden');
      document.getElementById('btnCancelTask')?.classList.add('hidden');
      document.getElementById('btnDismissTask')?.classList.remove('hidden');
      if (st.title) {
        document.getElementById('taskTitle').textContent = st.last_error ? ('❌ ' + st.last_error) : ('✅ 任务完成：' + st.title);
      }
      if (st.elapsed_text) document.getElementById('taskProg').textContent = `总耗时 ${st.elapsed_text}`;
    }
    // Reveal logPanel BEFORE rendering & scrolling so scrollHeight is non-zero
    document.getElementById('logPanel').classList.remove('hidden');
    userCollapsedLog = false;
    logAutoScroll = true;
    syncToggleLogBtn();
    if (lines.length) {
      renderAllTermLines(lines);
    } else {
      scrollTermToBottom(true);
    }
    banner?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
  } catch (err) {
    toast('读取日志失败：' + err.message);
  }
}
async function copyTaskLogs() {
  try {
    const res = await apiJson('/api/logs/full').catch(() => ({ lines: [] }));
    const raw = (res.lines && res.lines.length)
      ? res.lines.join('\n')
      : (taskLogRawLines.length ? taskLogRawLines.join('\n') : (document.getElementById('termBox')?.textContent || '').trim());
    if (!raw.trim()) return toast('暂无可复制的日志');
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(raw);
    } else {
      const ta = document.createElement('textarea');
      ta.value = raw;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
    }
    toast('已复制完整日志');
  } catch {
    toast('复制失败，可查看 outputs/latest_debug.log');
  }
}
async function cancelTask() {
  pendingSingleShotIdx = -1;
  await apiJson('/api/task/cancel', { method: 'POST' }).catch(() => {});
  toast('正在停止任务...');
}

/* Bug I / Q7: cancel one system task by id without touching others or render jobs. */
async function cancelSystemTask(id) {
  if (!id) return;
  try {
    const res = await apiJson('/api/task/cancel', {
      method: 'POST',
      body: JSON.stringify({ task_id: id }),
    });
    toast(res?.ok === false ? '该任务已结束' : '正在停止该项后台任务...');
  } catch (err) {
    toast('取消失败：' + (err?.detail || err?.message || ''));
  }
}

/* ================= STAGE & GALLERY & HANDOFF ================= */
function selectGalleryItem(item) {
  activeStageItem = item;
  if (item.kind && item.kind !== task) setTask(item.kind);
  else renderActiveStage();
  renderGallery();
}

function pauseAllStageVideos() {
  ['vidSwapOrig', 'vidSwapOut', 'vidCurtOrig', 'vidCurtOut', 'vidXrayOrig', 'vidXrayOut', 'vidMainOut',
   'vidUpOut', 'vidUpSrcSplit', 'vidUpOutSplit', 'vidUpSrcCurt', 'vidUpOutCurt', 'vidUpSrcXray', 'vidUpOutXray'].forEach(id => {
    const v = document.getElementById(id);
    if (v) { try { v.pause(); } catch {} }
  });
}

let upscaleCompareMode = 'single';
const UPSCALE_IMG_IDS = ['imgUpOut', 'imgUpSrcSplit', 'imgUpOutSplit', 'imgUpSrcCurt', 'imgUpOutCurt', 'imgUpSrcXray', 'imgUpOutXray'];
const UPSCALE_VID_IDS = ['vidUpOut', 'vidUpSrcSplit', 'vidUpOutSplit', 'vidUpSrcCurt', 'vidUpOutCurt', 'vidUpSrcXray', 'vidUpOutXray'];

function _setUpscaleMedia(it, has) {
  pauseAllStageVideos();
  UPSCALE_VID_IDS.forEach(id => {
    const v = document.getElementById(id);
    if (v) { try { v.pause(); } catch {} v.removeAttribute('src'); }
  });
  UPSCALE_IMG_IDS.forEach(id => { const im = document.getElementById(id); if (im) im.removeAttribute('src'); });
  if (!has || !it) {
    UPSCALE_IMG_IDS.forEach(id => document.getElementById(id)?.classList.add('hidden'));
    UPSCALE_VID_IDS.forEach(id => document.getElementById(id)?.classList.add('hidden'));
    document.getElementById('stUpCompareBar')?.classList.add('hidden');
    return;
  }
  const isVid = !/\.(png|jpe?g|webp)$/i.test(it.name || it.url || '');
  const src = it.source_url || '';
  UPSCALE_IMG_IDS.forEach(id => {
    const el = document.getElementById(id);
    if (!el) return;
    const isSrc = id.includes('Src');
    const show = !isVid && (isSrc ? !!src : true);
    el.classList.toggle('hidden', !show);
    if (show) el.src = isSrc ? src : it.url;
  });
  UPSCALE_VID_IDS.forEach(id => {
    const el = document.getElementById(id);
    if (!el) return;
    const isSrc = id.includes('Src');
    const show = isVid && (isSrc ? !!src : true);
    el.classList.toggle('hidden', !show);
    if (show) el.src = isSrc ? src : it.url;
  });
  document.getElementById('stUpCompareBar')?.classList.toggle('hidden', !src);
  if (!src) upscaleCompareMode = 'single';
  _applyUpscaleCompareMode();
}

function _applyUpscaleCompareMode() {
  const it = activeStageItem;
  const hasSrc = !!(it && it.kind === 'upscale' && it.source_url);
  const mode = hasSrc ? (['single', 'split', 'curtain', 'xray'].includes(upscaleCompareMode) ? upscaleCompareMode : 'single') : 'single';
  document.querySelectorAll('#stUpModeSeg .seg-item').forEach(b => b.classList.toggle('active', b.dataset.v === mode));
  const show = (id, on) => document.getElementById(id)?.classList.toggle('hidden', !on);
  show('stUpSingle', mode === 'single');
  show('stUpSplit', mode === 'split');
  show('stUpCurtain', mode === 'curtain');
  show('stUpXray', mode === 'xray');
  show('stUpFullscreenBtn', mode !== 'single');
  if (mode !== 'single') pauseAllStageVideos();
}

function setUpscaleCompareMode(mode) {
  upscaleCompareMode = ['single', 'split', 'curtain', 'xray'].includes(mode) ? mode : 'single';
  _applyUpscaleCompareMode();
}

function toggleUpscaleFullscreen() {
  const el = document.getElementById('stUpMedia');
  if (!el) return;
  try {
    if (document.fullscreenElement) document.exitFullscreen?.();
    else el.requestFullscreen?.();
  } catch {}
}

function dragUpCurt(ev) {
  const box = document.getElementById('stUpCurtain');
  if (!box || box.classList.contains('hidden')) return;
  const rect = box.getBoundingClientRect();
  if (!rect.width) return;
  const clientX = ev.touches?.[0]?.clientX ?? ev.clientX;
  const x = Math.max(0, Math.min(100, ((clientX - rect.left) / rect.width) * 100));
  const top = document.getElementById('upCurtTop');
  const line = document.getElementById('upCurtLine');
  if (top) top.style.clipPath = `inset(0 0 0 ${x}%)`;
  if (line) line.style.left = x + '%';
}

function updateUpXrayOpacity(el) {
  const box = document.getElementById('stUpXray');
  if (!box) return;
  const ranges = box.querySelectorAll('.xray-slider-row input[type="range"]');
  const a = Number(ranges[0]?.value ?? 100) / 100;
  const b = Number(ranges[1]?.value ?? 50) / 100;
  const srcLayer = document.getElementById('upXraySrcLayer');
  const outLayer = document.getElementById('upXrayOutLayer');
  if (srcLayer) srcLayer.style.opacity = String(a);
  if (outLayer) outLayer.style.opacity = String(b);
  const sa = document.getElementById('upXraySrcVal'); if (sa) sa.textContent = Math.round(a * 100) + '%';
  const ob = document.getElementById('upXrayOutVal'); if (ob) ob.textContent = Math.round(b * 100) + '%';
}

function syncUpTimes(srcId) {
  const src = document.getElementById(srcId);
  if (!src) return;
  const t = src.currentTime || 0;
  UPSCALE_VID_IDS.forEach(id => {
    if (id === srcId) return;
    const v = document.getElementById(id);
    if (v && v.getAttribute('src') && Math.abs((v.currentTime || 0) - t) > 0.12) {
      try { v.currentTime = t; } catch {}
    }
  });
}

function initUpscaleCompareBindings() {
  UPSCALE_VID_IDS.forEach(id => {
    const el = document.getElementById(id);
    if (!el || el._upSyncBound) return;
    el._upSyncBound = true;
    el.addEventListener('play', () => {
      UPSCALE_VID_IDS.forEach(other => {
        if (other === id) return;
        const v = document.getElementById(other);
        if (v && !v.paused) { try { v.pause(); } catch {} }
      });
      syncUpTimes(id);
    });
    el.addEventListener('seeking', () => syncUpTimes(id));
    el.addEventListener('seeked', () => syncUpTimes(id));
    el.addEventListener('ratechange', () => {
      UPSCALE_VID_IDS.forEach(other => {
        if (other === id) return;
        const v = document.getElementById(other);
        if (v && v.getAttribute('src')) { try { v.playbackRate = el.playbackRate; } catch {} }
      });
    });
  });
}

// P-3: gallery list returns compact meta (meta_lite=true); fetch full .meta.json lazily when selected/reused.
async function ensureFullMeta(it) {
  if (!it || !it.meta || !it.meta.meta_lite || it.meta.params) return it?.meta || {};
  if (it._metaPromise) return it._metaPromise;
  it._metaPromise = (async () => {
    try {
      const res = await apiJson(`/api/gallery/meta?kind=${encodeURIComponent(it.kind || task)}&rel=${encodeURIComponent(it.rel || it.name || '')}`);
      if (res && res.meta && typeof res.meta === 'object' && !Array.isArray(res.meta)) {
        it.meta = res.meta;
      }
    } catch (e) {
      // Missing meta or network failure: keep compact meta and do not block preview.
    } finally {
      it._metaPromise = null;
    }
    return it.meta || {};
  })();
  return it._metaPromise;
}

function _ensureStageMeta(it) {
  if (!it || !it.meta || !it.meta.meta_lite || it.meta.params || it._metaPromise || it._metaChecked) return;
  ensureFullMeta(it).then(() => {
    if (!it.meta || it.meta.meta_lite) it._metaChecked = true;
    if (activeStageItem === it) renderActiveStage();
  });
}

// P-4: external upscale sources are not copied during gallery scan; materialize cache on demand via /api/upscale-source.
function _ensureUpscaleSource(it) {
  if (!it || it.kind !== 'upscale' || !it.meta?.meta_lite || it.source_url || it._sourcePromise || it._sourceChecked) return;
  it._sourcePromise = (async () => {
    try {
      const res = await apiJson(`/api/upscale-source?rel=${encodeURIComponent(it.rel || it.name || '')}`);
      if (res && res.url) {
        it.source_url = res.url;
        it.source_name = res.name || it.source_name || '';
      }
    } catch (e) {
    } finally {
      it._sourcePromise = null;
      it._sourceChecked = true;
    }
  })();
  it._sourcePromise.then(() => {
    if (activeStageItem === it) renderActiveStage();
  });
}

function renderActiveStage() {
  pauseAllStageVideos();
  const it = activeStageItem;
  _ensureStageMeta(it);
  _ensureUpscaleSource(it);
  if (task === 'swap') {
    const has = it && it.kind === 'swap';
    document.getElementById('stSwapEmpty')?.classList.toggle('hidden', has);
    document.getElementById('stSwapMedia')?.classList.toggle('hidden', !has);
    document.getElementById('stSwapDl')?.classList.toggle('hidden', !has);
    document.getElementById('stSwapLastFrame')?.classList.toggle('hidden', !has);
    document.getElementById('stSwapToUp')?.classList.toggle('hidden', !has);
    document.getElementById('stSwapReuse')?.classList.toggle('hidden', !(has && it.meta?.params));
    if (has) {
      const seedTag = (it.meta?.seed != null && Number(it.meta.seed) >= 0) ? `seed=${it.meta.seed}` : '';
      const durTag = it.meta?.duration ? `${it.meta.duration}s` : '';
      const stepTag = it.meta?.step_desc ? `步数 ${it.meta.step_desc}` : '';
      const elapsedTag = it.elapsed_text ? `耗时 ${it.elapsed_text}` : '';
      document.getElementById('stSwapMeta').textContent = [it.meta?.size || '', durTag, seedTag, stepTag, elapsedTag, it.time_str || ''].filter(Boolean).join(' · ');
      document.getElementById('stSwapDl').href = it.url;
      document.getElementById('vidSwapOut').src = it.url;
      document.getElementById('vidCurtOut').src = it.url;
      const vxOut = document.getElementById('vidXrayOut');
      if (vxOut) vxOut.src = it.url;
      document.getElementById('vidSwapOrig').src = it.orig_url || it.url;
      document.getElementById('vidCurtOrig').src = it.orig_url || it.url;
      const vxOrig = document.getElementById('vidXrayOrig');
      if (vxOrig) vxOrig.src = it.orig_url || it.url;
      pauseAllStageVideos();
    }
  } else if (task === 'video') {
    const has = it && it.kind === 'video';
    document.getElementById('stVidEmpty')?.classList.toggle('hidden', has);
    document.getElementById('stVidMedia')?.classList.toggle('hidden', !has);
    document.getElementById('stVidDl')?.classList.toggle('hidden', !has);
    document.getElementById('stVidLastFrame')?.classList.toggle('hidden', !has);
    document.getElementById('stVidToUp')?.classList.toggle('hidden', !has);
    document.getElementById('stVidReuse')?.classList.toggle('hidden', !(has && it.meta?.params));
    if (has) {
      const seedTag = (it.meta?.seed != null && Number(it.meta.seed) >= 0) ? `seed=${it.meta.seed}` : '';
      const stepTag = it.meta?.step_desc ? `步数 ${it.meta.step_desc}` : '';
      const elapsedTag = it.elapsed_text ? `耗时 ${it.elapsed_text}` : '';
      document.getElementById('stVidMeta').textContent = [it.meta?.size || '', it.meta?.seconds ? `${it.meta.seconds}s` : '', seedTag, stepTag, elapsedTag, it.size_mb ? `${it.size_mb}MB` : ''].filter(Boolean).join(' · ');
      document.getElementById('stVidDl').href = it.url;
      const mv = document.getElementById('vidMainOut');
      mv.src = it.url;
      try { mv.pause(); } catch {}
    }
  } else if (task === 'upscale') {
    const has = it && it.kind === 'upscale';
    document.getElementById('stUpEmpty')?.classList.toggle('hidden', has);
    document.getElementById('stUpMedia')?.classList.toggle('hidden', !has);
    document.getElementById('stUpDl')?.classList.toggle('hidden', !has);
    document.getElementById('stUpAgain')?.classList.toggle('hidden', !has);
    document.getElementById('stUpReuse')?.classList.toggle('hidden', !(has && it.meta?.params));
    if (has) {
      const seedTag = (it.meta?.seed != null && Number(it.meta.seed) >= 0) ? `seed=${it.meta.seed}` : '';
      const stepTag = it.meta?.step_desc ? `步数 ${it.meta.step_desc}` : '';
      const elapsedTag = it.elapsed_text ? `耗时 ${it.elapsed_text}` : '';
      document.getElementById('stUpMeta').textContent = [it.meta?.upscaler_family || '超分', `${it.meta?.scale || 2}×`, it.meta?.size || '', seedTag, stepTag, elapsedTag, it.size_mb ? `${it.size_mb}MB` : ''].filter(Boolean).join(' · ');
      document.getElementById('stUpDl').href = it.url;
      _setUpscaleMedia(it, true);
      initUpscaleCompareBindings();
    } else {
      _setUpscaleMedia(null, false);
    }
  } else {
    const has = it && it.kind === 'image';
    document.getElementById('stImgEmpty')?.classList.toggle('hidden', has);
    document.getElementById('stImgMedia')?.classList.toggle('hidden', !has);
    ['stImgToSwap', 'stImgToVid', 'stImgToUp', 'stImgDl'].forEach(id => document.getElementById(id)?.classList.toggle('hidden', !has));
    document.getElementById('stImgReuse')?.classList.toggle('hidden', !(has && it.meta?.params));
    if (has) {
      const seedTag = (it.meta?.seed != null && Number(it.meta.seed) >= 0) ? `seed=${it.meta.seed}` : '';
      const stepTag = it.meta?.step_desc ? `步数 ${it.meta.step_desc}` : '';
      const elapsedTag = it.elapsed_text ? `耗时 ${it.elapsed_text}` : '';
      const srcTag = it.meta?.resized_to_source ? `Lanczos→${it.meta.source_size || '原尺寸'}` : '';
      document.getElementById('stImgMeta').textContent = [it.meta?.size || '', it.meta?.used_h3_image_dit ? 'H3-Image' : '单帧', seedTag, stepTag, elapsedTag, srcTag, it.size_mb ? `${it.size_mb}MB` : ''].filter(Boolean).join(' · ');
      document.getElementById('stImgDl').href = it.url;
      document.getElementById('imgMainOut').src = it.url;
    }
  }
}

function handoffActiveToUpscale() {
  if (!activeStageItem || !activeStageItem.path) return toast('请先选择一个已生成的成片');
  state.upscale.inputPath = activeStageItem.path;
  state.upscale.inputUrl = activeStageItem.url;
  state.upscale.inputName = activeStageItem.name || _shotBaseName(activeStageItem.path);
  state.upscale.inputMediaType = /\.(png|jpe?g|webp)$/i.test(state.upscale.inputName) ? 'image' : 'video';
  state.upscale.inputMeta = (activeStageItem.width && activeStageItem.height) ? { width: activeStageItem.width, height: activeStageItem.height } : null;
  renderUpscaleDrops();
  setTask('upscale');
  toast('已载入至「高清超分」，可立即开始 2×/4× 超分');
}

function selectGalleryByName(rel) {
  const g = (galleryItems || []).find(x => (x.rel || x.name) === rel || x.name === rel);
  if (g) selectGalleryItem(g);
}

function renderGallery() {
  const row = document.getElementById('galRow');
  if (!row) return;
  const titles = { swap: '最近换人', video: '最近视频', image: '最近生图', upscale: '最近超分' };
  const empties = {
    swap: '暂无换人作品，生成后会自动展示在这里',
    video: '暂无视频作品，生成后会自动展示在这里',
    image: '暂无生图作品，生成后会自动展示在这里',
    upscale: '暂无超分作品，超分完成后会自动展示在这里'
  };
  const titleEl = document.getElementById('galTitle');
  if (titleEl) titleEl.textContent = `${titles[task] || '最近作品'}（点击回看 / 复用参数）`;
  let list = (galleryItems || []).filter(g => g.kind === task);
  if (galStarredOnly) list = list.filter(g => !!g.starred);
  const starBtn = document.getElementById('galStarFilterBtn');
  if (starBtn) starBtn.classList.toggle('btn-blue', galStarredOnly);
  if (!list.length) {
    row.innerHTML = `<div class="sub" style="grid-column:1/-1;text-align:center;padding:14px;">${galStarredOnly ? '暂无收藏作品' : (empties[task] || '暂无历史作品，生成后会自动展示在这里')}</div>`;
    return;
  }
  const tagMap = { swap: '换人', video: '视频', image: '图片', upscale: '超分' };
  // BASE-03：客户端分页（8/页）。自动刷新后保留当前页，越界自动回退到最后一页。
  const totalPages = Math.max(1, Math.ceil(list.length / GAL_PAGE_SIZE));
  if (galPage > totalPages) galPage = totalPages;
  if (galPage < 1) galPage = 1;
  const startIdx = (galPage - 1) * GAL_PAGE_SIZE;
  const pageItems = list.slice(startIdx, startIdx + GAL_PAGE_SIZE);
  row.innerHTML = pageItems.map(g => {
    const key = g.rel || g.name;
    const isAct = activeStageItem && ((activeStageItem.rel || activeStageItem.name) === key);
    const orientCls = g.orientation === 'portrait' ? 'gal-portrait' : (g.orientation === 'square' ? 'gal-square' : 'gal-landscape');
    const isImgCard = g.kind === 'image' || (g.kind === 'upscale' && /\.(png|jpe?g|webp)$/i.test(g.name || g.url || ''));
    const cardThumb = String(g.thumb_url || '').trim();
    const cardName = String(g.name || key);
    const cardMedia = isImgCard
      ? `<img src="${esc(cardThumb || g.url)}" loading="lazy" />`
      : (cardThumb ? `<img src="${esc(cardThumb)}" loading="lazy" />` : `<video src="${esc(g.url)}" muted preload="metadata"></video>`);
    return `
    <div class="gal-card ${isAct ? 'active' : ''}" data-rel="${esc(key)}" onclick="selectGalleryByName(this.dataset.rel)">
      <div class="gal-th ${orientCls}">
        ${cardMedia}
        <span class="gal-t">${tagMap[g.kind] || g.kind}</span>
        <button class="gal-star ${g.starred ? 'on' : ''}" title="${g.starred ? '取消收藏' : '收藏'}" data-kind="${esc(g.kind)}" data-rel="${esc(key)}" onclick="toggleGalleryStar(this.dataset.kind,this.dataset.rel,event)">★</button>
        <button class="gal-x" title="删除作品" data-kind="${esc(g.kind)}" data-name="${esc(g.name)}" data-rel="${esc(key)}" onclick="event.stopPropagation();deleteGallery(this.dataset.kind,this.dataset.name,this.dataset.rel)">×</button>
      </div>
      <div data-i18n-skip class="gal-n mono" title="${esc(g.path || key)}">${esc(cardName)}</div>
      ${g.elapsed_text ? `<div class="gal-elapsed" data-i18n-skip>⏱ ${esc(g.elapsed_text)}</div>` : ''}
    </div>`;
  }).join('');
  // 分页控件：总项数 <=8 时隐藏；禁用态按边界正确设置；文案 "x / y · 共 n 项"。
  const pager = document.getElementById('galPager');
  if (pager && pager.style) {
    pager.style.display = list.length > GAL_PAGE_SIZE ? 'flex' : 'none';
    const info = document.getElementById('galPageInfo');
    if (info) info.textContent = `${galPage} / ${totalPages} · 共 ${list.length} 项`;
    const prev = document.getElementById('galPrev');
    const next = document.getElementById('galNext');
    if (prev) prev.disabled = galPage <= 1;
    if (next) next.disabled = galPage >= totalPages;
  }
}

// BASE-03：切换画廊页（含边界钳制）。
function setGalPage(p) {
  galPage = Math.max(1, Number(p) || 1);
  renderGallery();
}

async function deleteGallery(kind, name, rel = '') {
  const disp = rel || name;
  if (!(await appConfirm(I18n.text('确定删除作品 ' + I18n.protect(disp) + '？'), { confirmText: I18n.text('删除'), danger: true }))) return false;
  try {
    await apiJson('/api/gallery/delete', { method: 'POST', body: JSON.stringify({ kind, name, rel: rel || name }) });
    if (activeStageItem && ((activeStageItem.rel || activeStageItem.name) === disp)) activeStageItem = null;
    await loadGallery();
    renderActiveStage();
    toast('已删除');
    return true;
  } catch (err) { toast(err.message); return false; }
}

// 资产中心：批量删除选中作品（后端逐项复用 gallery_delete，单项失败不阻断其余）。
async function deleteGalleryBatch(entries, opts = {}) {
  const items = (Array.isArray(entries) ? entries : [])
    .map(x => {
      const kind = String((x && x.kind) || '');
      const rel = String((x && (x.rel || x.name)) || '');
      return { kind, name: String((x && (x.name || x.rel)) || ''), rel };
    })
    .filter(x => x.kind && x.rel);
  if (!items.length) return { ok: false, empty: true, deleted: 0, failed: [] };
  if (!(opts && opts.skipConfirm)) {
    const msg = I18n.text('确定删除选中的 ' + items.length + ' 个作品？删除后文件将从磁盘移除，无法恢复。');
    if (!(await appConfirm(msg, { confirmText: I18n.text('批量删除'), title: I18n.text('请确认'), danger: true }))) {
      return { ok: false, canceled: true, deleted: 0, failed: [] };
    }
  }
  try {
    const res = await apiJson('/api/gallery/delete-batch', { method: 'POST', body: JSON.stringify({ items }) });
    const failed = Array.isArray(res && res.failed) ? res.failed : [];
    const deletedN = Number(res && res.deleted) || 0;
    const failKeys = new Set(failed.map(f => String((f && f.kind) || '') + '::' + String((f && (f.rel || f.name)) || '')));
    // 舞台作品若已被删除则清空预览。
    if (activeStageItem) {
      const aKey = String(activeStageItem.kind || '') + '::' + String(activeStageItem.rel || activeStageItem.name || '');
      if (items.some(x => x.kind + '::' + x.rel === aKey) && !failKeys.has(aKey)) activeStageItem = null;
    }
    await loadGallery();
    renderActiveStage();
    if (deletedN > 0) toast('已删除 ' + deletedN + (failed.length ? ' 个作品，' + failed.length + ' 个失败' : ' 个作品'));
    else if (failed.length) toast(I18n.text('批量删除失败：') + String((failed[0] && failed[0].error) || ''));
    return { ok: true, deleted: deletedN, failed };
  } catch (err) {
    toast(err.message);
    return { ok: false, deleted: 0, failed: [], error: err.message };
  }
}

// 资产中心：一键清空作品（kind 缺省=全部四种类型；后端按桶循环删除输出目录文件）。
async function clearGalleryWorks(kind = '', opts = {}) {
  const k = String(kind || '').trim().toLowerCase();
  const counts = getGalleryCounts() || {};
  const total = (!k || k === 'all' || k === '*')
    ? Math.max(0, Number(counts.all) || 0)
    : Math.max(0, Number(counts[k]) || 0);
  if (!total) return { ok: false, empty: true, deleted: 0 };
  if (!(opts && opts.skipConfirm)) {
    const msg = I18n.text('确定一键清空全部 ' + total + ' 个作品？将删除输出目录中的作品文件与元数据，无法恢复。');
    if (!(await appConfirm(msg, { confirmText: I18n.text('一键清空'), title: I18n.text('请确认'), danger: true }))) {
      return { ok: false, canceled: true, deleted: 0 };
    }
  }
  try {
    const res = await apiJson('/api/gallery/clear', { method: 'POST', body: JSON.stringify({ kind: k || 'all' }) });
    const allCleared = !k || k === 'all' || k === '*';
    if (activeStageItem && (allCleared || String(activeStageItem.kind || '') === k)) activeStageItem = null;
    await loadGallery();
    renderActiveStage();
    const n = Number(res && res.deleted) || 0;
    toast('已清空 ' + n + ' 个作品');
    return { ok: true, deleted: n, failed: Number(res && res.failed) || 0 };
  } catch (err) {
    toast(err.message);
    return { ok: false, deleted: 0, error: err.message };
  }
}

async function extractLastFrameToVideo(kindArg = '', relArg = '', pathArg = '') {
  const useActive = !relArg && !pathArg;
  const item = useActive ? activeStageItem : null;
  const kind = kindArg || item?.kind || '';
  const rel = relArg || item?.rel || item?.name || '';
  const srcPath = pathArg || (useActive ? (item?.path || '') : '');
  if (!['video', 'swap'].includes(kind) || (!rel && !srcPath)) {
    return toast('请先选择一个已生成的视频作品');
  }
  try {
    toast('正在提取视频最后一帧...');
    const res = await apiJson('/api/extract-last-frame', {
      method: 'POST',
      body: JSON.stringify({ kind, rel, name: rel, path: srcPath })
    });
    closeTaskDrawer();
    const prevVidLora = state.video.lora;
    if (state.video.submode === 'fl2va') {
      state.video.firstPath = res.path;
      state.video.firstUrl = res.url;
      state.video.firstName = res.name;
      state.video.firstMeta = null;
    } else {
      state.video.singlePath = res.path;
      state.video.singleUrl = res.url;
      state.video.singleName = res.name;
      state.video.singleMeta = null;
      setVidSubmode('standard');
      if (prevVidLora && prevVidLora !== 'auto' && prevVidLora !== 'none') {
        const mapped = _findSameFamilyLoraForRole(prevVidLora, inferVideoTargetRoleJs());
        if (mapped) syncVidField('lora', mapped, { silent: true });
      }
    }
    setTask('video');
    renderVidDrops();
    const frameMeta = (res.width && res.height)
      ? { probed: true, width: res.width, height: res.height, suggested_aspect: _classifyRatioJs(res.width, res.height) }
      : null;
    applySuggestedMediaAspect('video', frameMeta, res.url);
    schedulePreview(true);
    toast('已提取视频尾帧并设为下一段视频首帧');
  } catch (err) {
    toast(err.message);
  }
}

function handoffImage(dest) {
  if (!activeStageItem || activeStageItem.kind !== 'image' || !activeStageItem.path) return;
  if (dest === 'swap') {
    state.swap.rolePath = activeStageItem.path;
    state.swap.roleUrl = activeStageItem.url;
    state.swap.roleName = activeStageItem.name;
    renderSwapDrops();
    setTask('swap');
    toast('已将此图直接设为「视频换人」角色图');
  } else {
    state.video.singlePath = activeStageItem.path;
    state.video.singleUrl = activeStageItem.url;
    state.video.singleName = activeStageItem.name;
    state.video.singleMeta = (activeStageItem.width && activeStageItem.height)
      ? { probed: true, width: activeStageItem.width, height: activeStageItem.height, suggested_aspect: activeStageItem.aspect }
      : null;
    setVidSubmode('standard');
    renderVidDrops();
    setTask('video');
    applySuggestedMediaAspect('video', state.video.singleMeta, activeStageItem.url);
    toast('已将此图直接设为「视频生成」首帧图');
  }
}

async function reuseActiveStageMeta() {
  const it = activeStageItem;
  if (!it) return toast('该作品无保存的参数元数据');
  if (!it.meta?.params) await ensureFullMeta(it);
  const p = it.meta?.params;
  if (!p) return toast('该作品无保存的参数元数据');
  applyMetaParamsToWorkspace(it.kind, p);
  if (activeStageItem === it) renderActiveStage();
  toast('已从 .meta.json 完整恢复该作品参数');
}

function applyMetaParamsToWorkspace(kind, p) {
  if (!p || !['video', 'image', 'swap', 'upscale'].includes(kind)) return;
  if (task !== kind) setTask(kind);
  const setIfOpt = (id, val, fb) => {
    const el = document.getElementById(id);
    if (!el || val == null) return;
    el.value = [...el.options].some(o => o.value === val) ? val : (fb ?? el.value);
  };
  const _telaOut = (rel) => {
    // Tauri 2：Windows/Android 自定义协议 URL 为 http://<scheme>.localhost/<path>；其它平台为 <scheme>://localhost/<path>。
    const ua = String((typeof navigator !== 'undefined' && (navigator.userAgent || navigator.platform)) || '');
    const base = /Windows|Android/i.test(ua) ? 'http://tela-output.localhost/' : 'tela-output://localhost/';
    return base + rel;
  };
  const _restoreUploadUrl = (pathStr) => {
    const s = String(pathStr || '').trim();
    const bn = _shotBaseName(s);
    if (!bn) return '';
    // Tauri 适配点 #4：/outputs/xxx -> 自定义协议 URL（Rust 自定义协议，含穿越防护）。
    if (/[\\/]uploads[\\/]/i.test(s)) return _telaOut('uploads/' + encodeURIComponent(bn));
    const outM = s.match(/[\\/]outputs[\\/](videos|swaps|images|upscales)[\\/](.+)$/i);
    if (outM) return _telaOut(outM[1].toLowerCase() + '/' + outM[2].replace(/\\/g, '/').split('/').map(encodeURIComponent).join('/'));
    // P3-03：任意 outputs/ 子目录恢复 URL（仍由自定义协议做穿越防护）。
    const anyOut = s.match(/[\\/]outputs[\\/]([^\\/]+)[\\/](.+)$/i);
    if (anyOut && !/\.\./.test(s)) {
      return _telaOut(anyOut[1] + '/' + anyOut[2].replace(/\\/g, '/').split('/').map(encodeURIComponent).join('/'));
    }
    return '';
  };
  const _guessMediaType = (pathStr) => {
    const low = String(pathStr || '').toLowerCase();
    if (/\.(mp4|mov|mkv|webm|avi)$/.test(low)) return 'video';
    if (/\.(wav|mp3|m4a|flac|ogg|aac)$/.test(low)) return 'audio';
    return 'image';
  };
  if (p.out_name != null) syncBatchField('outName', p.out_name);
  if (p.out_dir != null) syncBatchField('outDir', p.out_dir);
  if (kind === 'upscale') {
    const prevUpPath = state.upscale.inputPath;
    state.upscale.inputPath = p.input_path || '';
    state.upscale.inputName = _shotBaseName(p.input_path);
    state.upscale.inputUrl = _restoreUploadUrl(p.input_path);
    state.upscale.inputMediaType = p.input_path ? _guessMediaType(p.input_path) : '';
    // Input changed -> the cached probe (dimensions/fps) is stale.
    if (p.input_path !== prevUpPath) state.upscale.inputMeta = null;
    renderUpscaleDrops();
    if (p.upscaler) syncUpscaleField('upscaler', p.upscaler);
    if (p.scale != null) syncUpscaleField('scale', p.scale);
    if (p.quant) syncUpscaleField('quant', p.quant);
    if (p.detail != null) syncUpscaleField('detail', p.detail);
    if (p.interval != null) syncUpscaleField('interval', p.interval);
    if (p.color_fix) syncUpscaleField('colorFix', p.color_fix);
    if (p.batch_size != null) syncUpscaleField('batchSize', p.batch_size);
    if (p.overlap != null) syncUpscaleField('overlap', p.overlap);
    if (p.tile != null) syncUpscaleField('tile', p.tile);
    if (p.tile_overlap != null) syncUpscaleField('tileOverlap', p.tile_overlap);
    if (p.noise != null) syncUpscaleField('noise', p.noise);
    if (p.crf != null && document.getElementById('puCrf')) document.getElementById('puCrf').value = p.crf;
    setIfOpt('puPixFmt', p.pix_fmt || 'yuv420p', 'yuv420p');
    if (p.seed != null && document.getElementById('puSeed')) document.getElementById('puSeed').value = p.seed;
    if (p.extra_args != null && document.getElementById('puExtra')) document.getElementById('puExtra').value = p.extra_args;
    schedulePreview(true);
  } else if (kind === 'video') {
    const prevS = state.video.singlePath;
    state.video.singlePath = p.ref_image || '';
    state.video.singleName = _shotBaseName(p.ref_image);
    state.video.singleUrl = p.ref_image ? ((p.ref_image === prevS && state.video.singleUrl) ? state.video.singleUrl : _restoreUploadUrl(p.ref_image)) : '';
    state.video.multiItems = Array.isArray(p.ref_items)
      ? p.ref_items.filter(Boolean).map(rp => ({ path: rp, url: _restoreUploadUrl(rp), name: _shotBaseName(rp), media_type: _guessMediaType(rp) }))
      : [];
    renderVidMultiList();
    const prevC = state.video.canvasPath;
    state.video.canvasPath = p.canvas_path || '';
    state.video.canvasName = _shotBaseName(p.canvas_path);
    state.video.canvasUrl = p.canvas_path ? ((p.canvas_path === prevC && state.video.canvasUrl) ? state.video.canvasUrl : _restoreUploadUrl(p.canvas_path)) : '';
    const prevM = state.video.maskPath;
    state.video.maskPath = p.mask_path || '';
    state.video.maskName = _shotBaseName(p.mask_path);
    state.video.maskUrl = p.mask_path ? ((p.mask_path === prevM && state.video.maskUrl) ? state.video.maskUrl : _restoreUploadUrl(p.mask_path)) : '';
    state.video.audioPath = p.audio_file || '';
    state.video.audioName = _shotBaseName(p.audio_file);
    const pvAudBtn = document.getElementById('pvAudioBtn');
    if (pvAudBtn) pvAudBtn.textContent = state.video.audioName || '选择外部音频文件';
    if (p.first_frame != null) {
      const prevF = state.video.firstPath;
      state.video.firstPath = p.first_frame || '';
      state.video.firstName = _shotBaseName(p.first_frame);
      state.video.firstUrl = p.first_frame
        ? ((p.first_frame === prevF && state.video.firstUrl) ? state.video.firstUrl : _restoreUploadUrl(p.first_frame))
        : '';
    }
    if (p.last_frame != null) {
      const prevL = state.video.lastPath;
      state.video.lastPath = p.last_frame || '';
      state.video.lastName = _shotBaseName(p.last_frame);
      state.video.lastUrl = p.last_frame
        ? ((p.last_frame === prevL && state.video.lastUrl) ? state.video.lastUrl : _restoreUploadUrl(p.last_frame))
        : '';
    }
    if (p.video_submode != null || p.ref_image != null || p.canvas_path != null) {
      // Legacy entries without video_submode must fall back to standard, not keep stale UI
      const sub = ['standard', 'multiref', 'fl2va', 'inpaint', 'shots', 'dub', 'extend'].includes(p.video_submode) ? p.video_submode : 'standard';
      setVidSubmode(sub);
    }
    if (Array.isArray(p.shots) && p.shots.length) {
      state.video.shots = p.shots.map(s => ({
        ...s,
        first_name: s.first_name || _shotBaseName(s.first_frame),
        last_name: s.last_name || _shotBaseName(s.last_frame),
        first_url: s.first_url || _restoreUploadUrl(s.first_frame),
        last_url: s.last_url || _restoreUploadUrl(s.last_frame),
      }));
      const hasRm = state.video.shots.some(s => (Array.isArray(s.refmod) && s.refmod.length) || (typeof s.refmod === 'string' && s.refmod.trim()));
      setShotsMode(hasRm ? 'refmod' : 'frames', { silent: true });
    }
    if (typeof p.shots_follow_first === 'boolean') syncShotsFollowFirst(p.shots_follow_first);
    if (typeof p.shots_split_export === 'boolean') syncShotsSplitExport(p.shots_split_export);
    renderVidDrops();
    renderInpaintDrops('video');
    if (p.denoise != null) syncInpaintField('video', 'denoise', p.denoise);
    if (p.mask_grow != null) syncInpaintField('video', 'maskGrow', p.mask_grow);
    if (p.mask_feather != null) syncInpaintField('video', 'maskFeather', p.mask_feather);
    if (p.mask_invert != null) syncInpaintField('video', 'maskInvert', !!p.mask_invert);
    if (p.diff_diffusion != null) syncInpaintField('video', 'diffDiffusion', p.diff_diffusion);
    if (p.facefix != null) syncInpaintField('video', 'facefix', !!p.facefix);
    state.video.refmods = _normalizeRefmodItems(p.refmods || []);
    renderRefmodLists('video');
    // Restore dub/extend clip state (tela v0.5.x / main extend anchors + prefix noise).
    // R9-03: always reset when absent so restoring an older history entry never leaks the
    // currently selected clip/anchor/prefix-noise into that task.
    state.video.dubVideo = p.dub_video || '';
    state.video.dubName = _shotBaseName(state.video.dubVideo);
    ['bVidDubName', 'pVidDubName'].forEach(id => { const el = document.getElementById(id); if (el) el.textContent = state.video.dubName || el.dataset.default || ''; });
    state.video.extendClip = p.extend_clip || '';
    state.video.extendName = _shotBaseName(state.video.extendClip);
    ['bVidExtendName', 'pVidExtendName'].forEach(id => { const el = document.getElementById(id); if (el) el.textContent = state.video.extendName || el.dataset.default || ''; });
    state.video.extendFrames = Math.max(0, Math.round(Number(p.extend_frames) || 0));
    ['bVidExtFrames', 'pVidExtFrames'].forEach(id => { const el = document.getElementById(id); if (el) el.value = state.video.extendFrames; });
    state.video.extendAt = (p.extend_at === null || p.extend_at === undefined || p.extend_at === '') ? null : Math.round(Number(p.extend_at) || 0);
    ['bVidExtAt', 'pVidExtAt'].forEach(id => { const el = document.getElementById(id); if (el) el.value = state.video.extendAt == null ? '' : state.video.extendAt; });
    state.video.extendNoAudio = !!p.extend_no_audio;
    ['bVidExtNoAudio', 'pVidExtNoAudio'].forEach(id => { const el = document.getElementById(id); if (el) el.checked = state.video.extendNoAudio; });
    state.video.extendSoft = !!p.extend_soft;
    ['bVidExtSoft', 'pVidExtSoft'].forEach(id => { const el = document.getElementById(id); if (el) el.checked = state.video.extendSoft; });
    syncExtendAnchor(p.extend_anchor != null ? p.extend_anchor : 'auto');
    syncExtendPrefixNoise(p.prefix_noise_aug != null ? p.prefix_noise_aug : 0);
    if (p.prompt != null) syncVidField('prompt', p.prompt);
    if (p.size) {
      const pair = _parseSizePairJs(p.size, 2560);
      if (pair) { state.video.customW = pair[0]; state.video.customH = pair[1]; }
    }
    if (p.aspect) syncVidField('aspect', p.aspect);
    if (p.mp) syncVidField('mp', p.mp);
    if (p.seconds) {
      const s = String(p.seconds);
      if (['2.5','3','5','10','15','20','30','45','60','90','120'].includes(s)) onVidDurPreset('p', s);
      else { onVidDurPreset('p', 'custom'); syncVidField('seconds', p.seconds, { keepCustom: true }); }
    }
    if (p.audio_mode) syncVidField('audio', p.audio_mode);
    if (p.keep_raw_prompt != null) document.getElementById('pvKeepRaw').checked = !!p.keep_raw_prompt;
    if (p.prompt_neg != null) document.getElementById('pvNeg').value = p.prompt_neg;
    setIfOpt('pvCkpt', p.checkpoint || 'auto', 'auto');
    setIfOpt('pvTextEnc', p.text_encoder || '', '');
    setIfOpt('pvDitQuant', p.dit_quant || 'auto', 'auto');
    setIfOpt('pvAttnQuant', p.attn_quant || 'auto', 'auto');
    setIfOpt('pvVaeEnc', p.vae_enc_quant || 'auto', 'auto');
    setIfOpt('pvVaeDec', p.vae_dec_quant || 'int8', 'int8');
    setIfOpt('pvRefCache', p.ref_cache || 'off', 'off');
    setIfOpt('pvLoraMode', p.lora_mode || 'auto', 'auto');
    setIfOpt('pvLora2', p.lora2 || '', '');
    if (p.lora2_strength != null) document.getElementById('pvLora2Str').value = p.lora2_strength;
    state.video.extraLoras = Array.isArray(p.extra_loras) ? p.extra_loras.map(x => ({ ...x })) : [];
    renderExtraLoras('video');
    setIfOpt('pvDwd', p.dwd_adapter || '', '');
    refreshCompatibilitySelects();
    if (p.lora != null) {
      const lEl = document.getElementById('pvLora');
      const okL = !lEl || [...lEl.options].some(o => o.value === p.lora);
      syncVidField('lora', okL ? p.lora : 'auto', { skipAlign: true });
    }
    if (p.lora_strength != null) syncVidField('loraStr', p.lora_strength);
    setIfOpt('pvSampler', p.sampler || 'auto', 'auto');
    document.getElementById('pvSteps').value = p.knots ? 0 : (p.steps ?? 0);
    document.getElementById('pvKnots').value = p.knots || '';
    document.getElementById('pvShift').value = p.shift || '';
    document.getElementById('pvCfg').value = p.cfg ?? 1.0;
    document.getElementById('pvNegWrap').classList.toggle('hidden', Number(p.cfg || 1) <= 1);
    document.getElementById('pvSpark').value = p.spark_mode || 'auto';
    document.getElementById('pvTau').value = p.spark_tau ?? '';
    const pvSpect = document.getElementById('pvSpectral');
    if (pvSpect) pvSpect.value = p.spectral || 'off';
    // R11-02: restore guidance/slg/refiner_residency/metadata_mode (defaults reset when absent).
    { const g = document.getElementById('pvGuidance'); if (g) g.value = p.guidance || 'off'; }
    { const sl = document.getElementById('pvSlg'); if (sl) sl.value = p.slg || ''; }
    setIfOpt('pvRefinerResidency', p.refiner_residency || 'auto', 'auto');
    setIfOpt('pvMetadataMode', p.metadata_mode || 'embed', 'embed');
    document.getElementById('pvWarm').value = p.spark_warmup ?? '';
    document.getElementById('pvMinRows').value = p.spark_min_rows ?? '';
    document.getElementById('pvStepCache').value = p.step_cache || 'off';
    const wm = p.window_mode || 'auto';
    document.getElementById('pvWinMode').value = wm;
    document.getElementById('pvWinManualRow').classList.toggle('hidden', wm !== 'manual');
    document.getElementById('pvWinF').value = p.window_frames || 141;
    document.getElementById('pvWinO').value = p.window_overlap || 39;
    setIfOpt('pvWinBlend', p.window_blend || 'auto', 'auto');
    setIfOpt('pvWinRope', p.window_rope || 'local', 'local');
    if (p.crf != null) document.getElementById('pvCrf').value = p.crf;
    setIfOpt('pvPixFmt', p.pix_fmt || 'yuv420p', 'yuv420p');
    setIfOpt('pvCudaGraph', p.cuda_graph || 'auto', 'auto');
    setIfOpt('pvRefVlmDrop', p.ref_vlm_drop || 'auto', 'auto');
    if (p.seed != null) document.getElementById('pvSeed').value = p.seed;
    syncChainedUpscale('video', 'upscaler', p.upscaler || 'off');
    if (p.upscaler_scale != null) syncChainedUpscale('video', 'scale', p.upscaler_scale);
    if (p.upscaler_quant != null) syncChainedUpscale('video', 'quant', p.upscaler_quant);
    if (p.upscaler_detail != null) syncChainedUpscale('video', 'detail', p.upscaler_detail);
    if (p.upscaler_interval != null) syncChainedUpscale('video', 'interval', p.upscaler_interval);
    if (p.upscaler_color_fix != null) syncChainedUpscale('video', 'colorFix', p.upscaler_color_fix);
    if (p.upscaler_tile != null) syncChainedUpscale('video', 'tile', p.upscaler_tile);
    syncLatentUpscale('video', 'latentUpscaler', p.latent_upscaler || 'off');
    setIfOpt('pvLuMode', p.latent_upscaler_mode || 'split', 'split');
    syncLatentUpscale('video', 'mode', p.latent_upscaler_mode || 'split');
    document.getElementById('pvLuS1').value = (p.latent_upscaler_s1 && Number(p.latent_upscaler_s1) > 0) ? p.latent_upscaler_s1 : '';
    syncLatentUpscale('video', 's1', p.latent_upscaler_s1 || 0);
    document.getElementById('pvLuS2').value = (p.latent_upscaler_s2 && Number(p.latent_upscaler_s2) > 0) ? p.latent_upscaler_s2 : '';
    syncLatentUpscale('video', 's2', p.latent_upscaler_s2 || 0);
    // R11-02: restore scale/custom size/split sigma/denoise into both state and DOM; reset when absent.
    setIfOpt('pvLuScaleSel', String(p.latent_upscaler_scale ?? 2), '2');
    const pvLuScaleEff = document.getElementById('pvLuScaleSel')?.value || '2';
    syncLatentUpscale('video', 'scaleSel', pvLuScaleEff);
    syncLatentUpscale('video', 'size', pvLuScaleEff === 'custom' ? (p.latent_upscaler_size || '') : '');
    syncLatentUpscale('video', 'splitSigma', p.latent_upscaler_split_sigma ?? '');
    syncLatentUpscale('video', 'denoise', p.latent_upscaler_denoise ?? 0.45);
    syncLatentUpscale('video', 'sparkWarmup', p.latent_upscaler_spark_warmup ?? '');
    setIfOpt('pvResidency', p.residency || 'auto', 'auto');
    setIfOpt('pvOneShot', p.one_shot || 'auto', 'auto');
    syncSparkReblockReuse('video', p.spark_reblock_reuse || 'on');
    state.video.dials = Array.isArray(p.dials) ? p.dials.map(x => ({ ...x })) : [];
    renderDialList('video');
    syncControlField('video', 'controlnet', p.controlnet || 'off');
    if (p.extra_args != null) document.getElementById('pvExtra').value = p.extra_args;
    activeRecipeId = '';
    state.video.proCustomized = true;
    renderRecipePills();
    updateBeginnerSyncBanner();
    drawSig();
    schedulePreview(true);
  } else if (kind === 'image') {
    const imgRefs = Array.isArray(p.ref_images) ? p.ref_images.filter(Boolean) : (p.ref_image ? [p.ref_image] : []);
    state.image.refs = imgRefs.map(rp => ({ path: rp, url: _restoreUploadUrl(rp), name: _shotBaseName(rp) }));
    renderImgRefList();
    state.image.canvasPath = p.canvas_path || '';
    state.image.canvasName = _shotBaseName(p.canvas_path);
    state.image.canvasUrl = _restoreUploadUrl(p.canvas_path);
    state.image.maskPath = p.mask_path || '';
    state.image.maskName = _shotBaseName(p.mask_path);
    state.image.maskUrl = _restoreUploadUrl(p.mask_path);
    renderInpaintDrops('image');
    if (p.image_submode != null || p.canvas_path != null) {
      const imgSub = ['standard', 'inpaint'].includes(p.image_submode) ? p.image_submode : 'standard';
      setImgSubmode(imgSub);
    }
    if (p.denoise != null) syncInpaintField('image', 'denoise', p.denoise);
    if (p.mask_grow != null) syncInpaintField('image', 'maskGrow', p.mask_grow);
    if (p.mask_feather != null) syncInpaintField('image', 'maskFeather', p.mask_feather);
    if (p.mask_invert != null) syncInpaintField('image', 'maskInvert', !!p.mask_invert);
    if (p.diff_diffusion != null) syncInpaintField('image', 'diffDiffusion', p.diff_diffusion);
    if (p.facefix != null) syncInpaintField('image', 'facefix', !!p.facefix);
    state.image.refmods = _normalizeRefmodItems(p.refmods || []);
    renderRefmodLists('image');
    if (p.prompt != null) syncImgField('prompt', p.prompt);
    if (p.size) {
      const pair = _parseSizePairJs(p.size, 6144);
      if (pair) { state.image.customW = pair[0]; state.image.customH = pair[1]; }
    }
    if (p.aspect) syncImgField('aspect', p.aspect);
    if (p.megapixels) syncImgField('mp', p.megapixels);
    if (p.keep_raw_prompt != null) document.getElementById('piKeepRaw').checked = !!p.keep_raw_prompt;
    setIfOpt('piCkpt', p.checkpoint || 'auto', 'auto');
    setIfOpt('piImgVae', p.image_vae || 'auto', 'auto');
    setIfOpt('piTextEnc', p.text_encoder || '', '');
    updateImgEngineBadge();
    refreshCompatibilitySelects();
    if (p.lora != null) {
      const lEl = document.getElementById('piLora');
      const okL = !lEl || [...lEl.options].some(o => o.value === p.lora);
      syncImgField('lora', okL ? p.lora : 'none');
    }
    if (p.lora_strength != null) syncImgField('loraStr', p.lora_strength);
    state.image.extraLoras = Array.isArray(p.extra_loras) ? p.extra_loras.map(x => ({ ...x })) : [];
    renderExtraLoras('image');
    if (p.steps != null) document.getElementById('piSteps').value = p.steps;
    if (p.cfg != null) document.getElementById('piCfg').value = p.cfg;
    const piSpect = document.getElementById('piSpectral');
    if (piSpect) piSpect.value = p.spectral || 'off';
    if (p.seed != null) document.getElementById('piSeed').value = p.seed;
    syncChainedUpscale('image', 'upscaler', p.upscaler || 'off');
    if (p.upscaler_scale != null) syncChainedUpscale('image', 'scale', p.upscaler_scale);
    if (p.upscaler_quant != null) syncChainedUpscale('image', 'quant', p.upscaler_quant);
    if (p.upscaler_detail != null) syncChainedUpscale('image', 'detail', p.upscaler_detail);
    if (p.upscaler_color_fix != null) syncChainedUpscale('image', 'colorFix', p.upscaler_color_fix);
    if (p.upscaler_tile != null) syncChainedUpscale('image', 'tile', p.upscaler_tile);
    syncImgField('colorMatch', p.color_match || 'off');
    if (p.extra_args != null) document.getElementById('piExtra').value = p.extra_args;
    schedulePreview(true);
  } else if (kind === 'swap') {
    const prevGuide = state.swap.vidPath;
    state.swap.rolePath = p.role_image || '';
    state.swap.roleName = _shotBaseName(p.role_image);
    state.swap.roleUrl = _restoreUploadUrl(p.role_image);
    state.swap.vidPath = p.guide_video || '';
    state.swap.vidName = _shotBaseName(p.guide_video);
    state.swap.vidUrl = _restoreUploadUrl(p.guide_video);
    // Guide changed -> cached probe (suggested aspect/duration) is stale.
    if (p.guide_video !== prevGuide) state.swap.vidMeta = null;
    const _metaRoles = Array.isArray(p.extra_ref_roles) ? p.extra_ref_roles : [];
    state.swap.extraRefs = Array.isArray(p.extra_ref_images)
      ? p.extra_ref_images.filter(Boolean).map((rp, idx) => ({ path: rp, url: _restoreUploadUrl(rp), name: _shotBaseName(rp), role: _metaRoles[idx] || 'outfit', customRole: '' }))
      : [];
    state.swap.maskPath = p.ref_mask || '';
    const psMaskBtn = document.getElementById('psMaskBtn');
    if (psMaskBtn) psMaskBtn.textContent = _shotBaseName(p.ref_mask) || '上传黑白遮罩 (可选)';
    document.getElementById('psMaskClr')?.classList.toggle('hidden', !state.swap.maskPath);
    renderSwapDrops();
    renderSwapExtraList();
    if (p.swap_engine != null || p.guide_video != null) {
      // Legacy entries without swap_engine must fall back to ref2va, not keep stale UI
      const eng = ['ref2va', 'viggle_swap', 'viggle_edit'].includes(p.swap_engine) ? p.swap_engine : 'ref2va';
      setSwapEngine(eng, { preserveCkpt: true, preserveMp: true, silent: true });
    }
    if (p.role_desc != null) syncSwapField('role', p.role_desc);
    if (p.target_desc != null) syncSwapField('target', p.target_desc);
    if (p.swap_scene_note != null) syncSwapField('sceneNote', p.swap_scene_note);
    if (p.custom_prompt != null) syncSwapField('customPrompt', p.custom_prompt);
    if (p.pins != null) syncSwapField('pins', p.pins);
    if (p.keyframe_until != null) syncSwapField('keyframeUntil', p.keyframe_until);
    if (p.size) {
      const pair = _parseSizePairJs(p.size, 2560);
      if (pair) { state.swap.customW = pair[0]; state.swap.customH = pair[1]; }
    }
    if (p.aspect) syncSwapField('aspect', p.aspect);
    if (p.mp) syncSwapField('mp', p.mp);
    if (p.duration_mode) syncSwapField('dur', p.duration_mode);
    if (p.start_sec != null) syncSwapField('start', p.start_sec);
    if (p.is_turnaround != null) syncSwapField('turn', !!p.is_turnaround);
    if (p.char_type) setSwapCharType(p.char_type);
    setIfOpt('pSwapStyle', p.prompt_style || 'concise', 'concise');
    if (p.keep_bg != null) document.getElementById('psKeepBg').checked = !!p.keep_bg;
    syncSwapField('blur', p.blur_mode || 'none');
    setIfOpt('psAudio', p.audio_mode || 'auto', 'auto');
    setIfOpt('psSpark', p.spark_mode || 'auto', 'auto');
    const psSpect = document.getElementById('psSpectral');
    if (psSpect) psSpect.value = p.spectral || 'off';
    setIfOpt('psCkpt', p.checkpoint || 'auto', 'auto');
    setIfOpt('psTextEnc', p.text_encoder || '', '');
    setIfOpt('psDitQuant', p.dit_quant || 'auto', 'auto');
    setIfOpt('psAttnQuant', p.attn_quant || 'auto', 'auto');
    setIfOpt('psVaeDec', p.vae_dec_quant || 'int8', 'int8');
    setIfOpt('psRefCache', p.ref_cache || 'off', 'off');
    setIfOpt('psGuideMp', p.guide_mp || 'auto', 'auto');
    refreshCompatibilitySelects();
    if (p.lora != null) {
      const swLEl = document.getElementById('psLora');
      const swOkL = !swLEl || [...swLEl.options].some(o => o.value === p.lora);
      syncSwapField('lora', swOkL ? p.lora : 'auto');
    }
    if (p.lora_strength != null) syncSwapField('loraStr', p.lora_strength);
    state.swap.extraLoras = Array.isArray(p.extra_loras) ? p.extra_loras.map(x => ({ ...x })) : [];
    renderExtraLoras('swap');
    if (p.ref_tokens) document.getElementById('psRefTokens').value = p.ref_tokens;
    state.swap.refmods = _normalizeRefmodItems(p.refmods || []);
    renderRefmodLists('swap');
    // Reset windowing controls even when an older history entry omits them,
    // so stale manual-window values never leak into the restored swap task.
    const swWinMode = p.window_mode || 'auto';
    document.getElementById('psWinMode').value = swWinMode;
    document.getElementById('psWinManualRow').classList.toggle('hidden', swWinMode !== 'manual');
    document.getElementById('psWinF').value = p.window_frames || 141;
    document.getElementById('psWinO').value = p.window_overlap || 39;
    setIfOpt('psWinBlend', p.window_blend || 'auto', 'auto');
    if (p.steps != null) document.getElementById('psSteps').value = p.steps;
    if (p.seed != null) document.getElementById('psSeed').value = p.seed;
    if (p.crf != null) document.getElementById('psCrf').value = p.crf;
    setIfOpt('psPixFmt', p.pix_fmt || 'yuv420p', 'yuv420p');
    setIfOpt('psCudaGraph', p.cuda_graph || 'auto', 'auto');
    syncChainedUpscale('swap', 'upscaler', p.upscaler || 'off');
    if (p.upscaler_scale != null) syncChainedUpscale('swap', 'scale', p.upscaler_scale);
    if (p.upscaler_quant != null) syncChainedUpscale('swap', 'quant', p.upscaler_quant);
    if (p.upscaler_detail != null) syncChainedUpscale('swap', 'detail', p.upscaler_detail);
    if (p.upscaler_interval != null) syncChainedUpscale('swap', 'interval', p.upscaler_interval);
    if (p.upscaler_color_fix != null) syncChainedUpscale('swap', 'colorFix', p.upscaler_color_fix);
    if (p.upscaler_tile != null) syncChainedUpscale('swap', 'tile', p.upscaler_tile);
    syncLatentUpscale('swap', 'latentUpscaler', p.latent_upscaler || 'off');
    setIfOpt('psLuMode', p.latent_upscaler_mode || 'split', 'split');
    syncLatentUpscale('swap', 'mode', p.latent_upscaler_mode || 'split');
    document.getElementById('psLuS1').value = (p.latent_upscaler_s1 && Number(p.latent_upscaler_s1) > 0) ? p.latent_upscaler_s1 : '';
    syncLatentUpscale('swap', 's1', p.latent_upscaler_s1 || 0);
    document.getElementById('psLuS2').value = (p.latent_upscaler_s2 && Number(p.latent_upscaler_s2) > 0) ? p.latent_upscaler_s2 : '';
    syncLatentUpscale('swap', 's2', p.latent_upscaler_s2 || 0);
    // R11-02: same latent-upscaler restore for the swap workspace.
    setIfOpt('psLuScaleSel', String(p.latent_upscaler_scale ?? 2), '2');
    const psLuScaleEff = document.getElementById('psLuScaleSel')?.value || '2';
    syncLatentUpscale('swap', 'scaleSel', psLuScaleEff);
    syncLatentUpscale('swap', 'size', psLuScaleEff === 'custom' ? (p.latent_upscaler_size || '') : '');
    syncLatentUpscale('swap', 'splitSigma', p.latent_upscaler_split_sigma ?? '');
    syncLatentUpscale('swap', 'denoise', p.latent_upscaler_denoise ?? 0.45);
    syncLatentUpscale('swap', 'sparkWarmup', p.latent_upscaler_spark_warmup ?? '');
    syncSparkReblockReuse('swap', p.spark_reblock_reuse || 'on');
    state.swap.dials = Array.isArray(p.dials) ? p.dials.map(x => ({ ...x })) : [];
    renderDialList('swap');
    syncControlField('swap', 'controlnet', p.controlnet || 'off');
    if (p.extra_args != null) document.getElementById('psExtra').value = p.extra_args;
    schedulePreview(true);
  }
}

/* ================= TWO-LIST TASK DRAWER (BATCH QUEUE + HISTORY) ================= */
function openTaskDrawer(tab = 'queue') {
  const mask = document.getElementById('taskDrawerModal');
  if (mask) {
    mask.classList.add('open');
    emitAppEvent('modal-open', { id: 'taskDrawerModal' });
  }
  switchTaskDrawerTab(tab);
  refreshQueueAndHistory();
}

function closeTaskDrawer() {
  const mask = document.getElementById('taskDrawerModal');
  if (mask) {
    mask.classList.remove('open');
    emitAppEvent('modal-close', { id: 'taskDrawerModal' });
  }
}

function switchTaskDrawerTab(tab) {
  taskDrawerTab = tab === 'history' ? 'history' : 'queue';
  document.getElementById('tdTabQueue')?.classList.toggle('active', taskDrawerTab === 'queue');
  document.getElementById('tdTabHistory')?.classList.toggle('active', taskDrawerTab === 'history');
  document.getElementById('tdPaneQueue')?.classList.toggle('hidden', taskDrawerTab !== 'queue');
  document.getElementById('tdPaneHistory')?.classList.toggle('hidden', taskDrawerTab !== 'history');
  if (taskDrawerTab === 'history') loadHistoryList();
  else renderBatchQueuePane();
}

// T5: re-render an open task drawer on a newly mounted shell from cached state without refetching.
function syncTaskDrawerAfterShellMount() {
  const tab = taskDrawerTab === 'history' ? 'history' : 'queue';
  document.getElementById('tdTabQueue')?.classList.toggle('active', tab === 'queue');
  document.getElementById('tdTabHistory')?.classList.toggle('active', tab === 'history');
  document.getElementById('tdPaneQueue')?.classList.toggle('hidden', tab !== 'queue');
  document.getElementById('tdPaneHistory')?.classList.toggle('hidden', tab !== 'history');
  if (tab === 'history') renderHistoryPane();
  else renderBatchQueuePane();
}

function applyQueueSnapshot(snap) {
  if (!snap || typeof snap !== 'object') return;
  // SSE system-task events may not carry the additive pending_downloads field; keep the last known list.
  if (!Object.prototype.hasOwnProperty.call(snap, 'pending_downloads') && Array.isArray(queueSnap?.pending_downloads)) {
    snap.pending_downloads = queueSnap.pending_downloads;
  }
  // P1-4 snapshot dedup: SSE push and 1.5s polling can deliver identical snapshots;
  // skip DOM writes when unchanged. Signature covers all UI-driving fields incl. completion_seq.
  let sig;
  try {
    sig = JSON.stringify([
      snap.total_queued, snap.history_count, snap.paused, snap.pending_count,
      snap.completion_seq, snap.system_busy, snap.system_title,
      // Bug I / I-3: include per-task fields so SSE + polling cannot dedup a real state change.
      snap.system_task_count,
      Array.isArray(snap.system_tasks) ? snap.system_tasks.map(x => [x?.id, x?.kind, x?.progress_text, x?.cancelled]) : null,
      snap.active?.id, snap.active?.title, snap.active?.progress,
      Array.isArray(snap.pending) ? snap.pending.map(x => [x?.id, x?.state, x?.title]) : null,
      Array.isArray(snap.failed) ? snap.failed.map(x => [x?.id, x?.title, x?.error]) : null,
      snap.failed_count,
      Array.isArray(snap.pending_downloads) ? snap.pending_downloads.map(x => [x?.id, x?.title, x?.queued_models]) : null,
    ]);
  } catch { sig = ''; }
  queueSnap = snap;
  if (sig && sig === queueSnapSig) return; // identical snapshot: skip further DOM writes
  queueSnapSig = sig;
  syncGalleryForCompletedTask(snap);
  const pendDlCount = Array.isArray(snap.pending_downloads) ? snap.pending_downloads.length : Number(snap.pending_download_count || 0);
  const failedCnt = Number(snap.failed_count ?? (Array.isArray(snap.failed) ? snap.failed.length : 0));
  const totalQ = Number(snap.total_queued || 0) + pendDlCount + failedCnt;
  const histCnt = Number(snap.history_count || 0);
  const topBadge = document.getElementById('taskDrawerBadge');
  if (topBadge) {
    topBadge.textContent = String(totalQ);
    topBadge.classList.toggle('idle', totalQ === 0);
  }
  const qCntEl = document.getElementById('tdCntQueue');
  if (qCntEl) {
    qCntEl.textContent = String(totalQ);
    qCntEl.classList.toggle('idle', totalQ === 0);
  }
  const hCntEl = document.getElementById('tdCntHistory');
  if (hCntEl) {
    hCntEl.textContent = String(histCnt);
    hCntEl.classList.toggle('idle', histCnt === 0);
  }
  if (document.getElementById('taskDrawerModal')?.classList.contains('open')) {
    renderBatchQueuePane();
  }
  emitAppEvent('queue-change', getQueueSummary());
}

async function refreshQueueAndHistory() {
  try {
    const q = await apiJson('/api/queue');
    applyQueueSnapshot(q);
    if (q.auto_shutdown) { if (appStatus) appStatus.auto_shutdown = q.auto_shutdown; updateAutoShutdownUi(); }
    if (q.notify) { if (appStatus) appStatus.notify = q.notify; }
  } catch {}
  await loadHistoryList();
}

function _kindBadgeLabel(kind) {
  if (kind === 'swap') return '视频换人';
  if (kind === 'video') return '视频生成';
  if (kind === 'image') return '超清生图';
  if (kind === 'upscale') return '高清超分';
  // Bug I / I-3: show the real system task kind instead of always "download".
  if (kind === 'download') return '模型下载';
  if (kind === 'ffmpeg') return 'FFmpeg 补齐';
  if (kind === 'cublas') return 'cuBLAS 补齐';
  if (kind === 'fix_all') return '一键修复环境';
  if (kind === 'quantize') return '模型量化';
  if (kind === 'refmod') return '编译 RefMod';
  if (kind === 'system') return '系统任务';
  return kind || '任务';
}

function _statusBadgeLabel(st) {
  if (st === 'running') return '执行中';
  if (st === 'queued' || st === 'pending') return '排队中';
  if (st === 'done') return '成功';
  if (st === 'failed') return '失败';
  if (st === 'canceled') return '已取消';
  return st || '';
}

function _seedModeLabel(sm) {
  if (sm === 'same') return '固定同种子';
  if (sm === 'increment') return '递增种子';
  return '随机抽卡';
}

function _queueTaskField(it, key) {
  if (!it || typeof it !== 'object') return '';
  const direct = it[key];
  if (direct !== undefined && direct !== null && direct !== '') return direct;
  const params = it.params;
  if (params && typeof params === 'object' && params[key] !== undefined && params[key] !== null && params[key] !== '') return params[key];
  return '';
}

function _queueTaskOutName(it) {
  const actual = String(it?.output_name || '').trim();
  const raw = actual || String(_queueTaskField(it, 'out_name') || '').trim();
  if (!raw) return '';
  const kind = String(it?.kind || '').toLowerCase();
  let ext = '';
  if (kind === 'video' || kind === 'swap') ext = 'mp4';
  else if (kind === 'image') ext = 'png';
  else if (kind === 'upscale') {
    const inp = String(_queueTaskField(it, 'input_path') || '');
    ext = /\.(png|jpe?g|webp|bmp)$/i.test(inp) ? 'png' : 'mp4';
  }
  if (!ext) return raw;
  // Backend resolve_output_name keeps non-target extensions and appends the target one (clip.mov -> clip.mov.mp4).
  return raw.toLowerCase().endsWith('.' + ext) ? raw : raw + '.' + ext;
}

function _queueTaskPrompt(it) {
  return String(_queueTaskField(it, 'prompt') || _queueTaskField(it, 'custom_prompt') || it?.title || '').trim();
}

function _queueTaskSeed(it) {
  const n = Number(_queueTaskField(it, 'seed'));
  return Number.isFinite(n) ? n : -1;
}

function renderBatchQueuePane() {
  const sumEl = document.getElementById('tdQueueSummary');
  const pauseBtn = document.getElementById('btnQueuePause');
  const listEl = document.getElementById('tdQueueList');
  if (!listEl) return;

  const active = queueSnap?.active || null;
  const pending = queueSnap?.pending || [];
  const failed = Array.isArray(queueSnap?.failed) ? queueSnap.failed : [];
  const paused = !!queueSnap?.paused;
  const systemTasks = Array.isArray(queueSnap?.system_tasks) ? queueSnap.system_tasks : [];
  const pendingDownloads = Array.isArray(queueSnap?.pending_downloads) ? queueSnap.pending_downloads : [];

  if (pauseBtn) pauseBtn.textContent = paused ? '恢复排队' : '暂停后续排队';
  if (sumEl) {
    // Bug I / I-3: summarize primary + N background tasks; details are listed below.
    const dlWait = pendingDownloads.length ? ` · 队列中等待下载 ${pendingDownloads.length} 项` : '';
    const failWait = failed.length ? ` · 失败 ${failed.length} 项` : '';
    let sumText;
    if (systemTasks.length > 1) sumText = `系统维护中：${systemTasks[0]?.title || queueSnap.system_title || ''} · 另有 ${systemTasks.length - 1} 项后台任务${dlWait}${failWait}`;
    else if (queueSnap?.system_busy) sumText = `系统维护中：${queueSnap.system_title || ''}${dlWait}${failWait}`;
    else if (active && pending.length) sumText = (paused ? `执行中 1 项 · 已暂停后续 ${pending.length} 项` : `执行中 1 项 · 排队等待 ${pending.length} 项`) + failWait;
    else if (active) sumText = `执行中 1 项${failWait}`;
    else if (pending.length) sumText = (paused ? `队列已暂停 · 待跑 ${pending.length} 项` : `排队等待 ${pending.length} 项`) + failWait;
    else if (pendingDownloads.length) sumText = `下载队列等待 ${pendingDownloads.length} 项${failWait}`;
    else if (failed.length) sumText = `队列空闲 · 失败 ${failed.length} 项`;
    else sumText = '队列空闲';
    sumEl.textContent = sumText;
  }

  const parts = [];
  if (active) {
    const srcTag = active.source === 'mcp' ? '<span class="td-pill mcp" data-i18n-skip>LAN MCP</span>' : '';
    const activeSeed = _queueTaskSeed(active);
    const seedTxt = activeSeed >= 0 ? `seed=${activeSeed}` : '随机种子';
    const activeOutName = _queueTaskOutName(active);
    const activePrompt = _queueTaskPrompt(active);
    parts.push(`<div class="td-card active-run">
      <div class="td-card-top">
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          <span class="td-pill running">执行中</span>
          <span class="td-pill canceled">${_kindBadgeLabel(active.kind)}</span>
          ${srcTag}
          <span class="td-card-title" data-i18n-skip>${esc(active.title)}</span>
        </div>
        <div class="td-ops">
          <button type="button" class="btn btn-sm" onclick="closeTaskDrawer();openLastTaskLog()">查看日志</button>
          <button type="button" class="btn btn-sm btn-red" onclick="removeQueueTask('${esc(active.id)}')">停止当前</button>
        </div>
      </div>
      <div class="td-meta-row">
        <span class="mono" data-i18n-skip>${esc(seedTxt)}</span>
        ${activeOutName ? `<span class="mono" data-i18n-skip title="输出文件名">输出：${esc(activeOutName)}</span>` : ''}
        <span data-i18n-skip>${esc(active.progress_text || '')}</span>
      </div>
      ${activePrompt ? `<div class="td-prompt" data-i18n-skip>${esc(activePrompt.slice(0, 180))}</div>` : ''}
    </div>`);
  }

  // Bug I / I-3: render each system task with real kind, progress and per-task cancel.
  systemTasks.forEach((st) => {
    const kindLabel = _kindBadgeLabel(st.kind || st.type);
    parts.push(`<div class="td-card system-run">
      <div class="td-card-top">
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          <span class="td-pill running">后台</span>
          <span class="td-pill canceled">${kindLabel}</span>
          <span class="td-card-title" data-i18n-skip>${esc(st.title || '')}</span>
        </div>
        <div class="td-ops">
          <button type="button" class="btn btn-sm btn-red" onclick="cancelSystemTask('${esc(st.id || '')}')" title="只取消这一项后台任务">取消此项</button>
        </div>
      </div>
      <div class="td-meta-row">
        <span data-i18n-skip>${esc(st.progress_text || '执行中')}</span>
        ${st.cancelled ? '<span class="td-pill canceled">取消中</span>' : ''}
      </div>
    </div>`);
  });

  // Queued model downloads: waiting for Models resource lock, executed FIFO.
  pendingDownloads.forEach((dl, idx) => {
    parts.push(`<div class="td-card">
      <div class="td-card-top">
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          <span class="td-pill queued mono" data-i18n-skip>#${idx + 1}</span>
          <span class="td-pill canceled">${_kindBadgeLabel('download')}</span>
          <span class="td-card-title" data-i18n-skip>${esc(dl.title || '下载模型')}</span>
        </div>
      </div>
      <div class="td-meta-row">
        <span>排队中，等待当前任务完成后依次下载</span>
        <span class="mono" data-i18n-skip>${Number(dl.queued_models || 0)} 项模型</span>
      </div>
    </div>`);
  });

  pending.forEach((it, idx) => {
    const srcTag = it.source === 'mcp' ? '<span class="td-pill mcp" data-i18n-skip>LAN MCP</span>' : '';
    const itemSeed = _queueTaskSeed(it);
    const seedTxt = itemSeed >= 0 ? `seed=${itemSeed}` : '随机种子';
    const itemOutName = _queueTaskOutName(it);
    const itemPrompt = _queueTaskPrompt(it);
    parts.push(`<div class="td-card">
      <div class="td-card-top">
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          <span class="td-pill queued mono" data-i18n-skip>#${idx + 1}</span>
          <span class="td-pill canceled">${_kindBadgeLabel(it.kind)}</span>
          ${srcTag}
          <span class="td-card-title" data-i18n-skip>${esc(it.title)}</span>
        </div>
        <div class="td-ops">
          <button type="button" class="btn btn-sm" ${idx === 0 ? 'disabled' : ''} title="上移" onclick="reorderPendingTask('${esc(it.id)}','up')">↑</button>
          <button type="button" class="btn btn-sm" ${idx === pending.length - 1 ? 'disabled' : ''} title="下移" onclick="reorderPendingTask('${esc(it.id)}','down')">↓</button>
          <button type="button" class="btn btn-sm" title="移出队列" onclick="removeQueueTask('${esc(it.id)}')">×</button>
        </div>
      </div>
      <div class="td-meta-row">
        <span class="mono" data-i18n-skip>${esc(seedTxt)}</span>
        ${it.batch_total > 1 ? `<span>${_seedModeLabel(it.seed_mode)}</span>` : ''}
        ${itemOutName ? `<span class="mono" data-i18n-skip title="输出文件名">输出：${esc(itemOutName)}</span>` : ''}
      </div>
      ${itemPrompt ? `<div class="td-prompt" data-i18n-skip>${esc(itemPrompt.slice(0, 160))}</div>` : ''}
    </div>`);
  });

  // Failed tasks are kept at the tail of the queue without blocking pending work; retry or delete.
  failed.forEach((it) => {
    const failedOutName = _queueTaskOutName(it);
    const failedPrompt = _queueTaskPrompt(it);
    const errMsg = it.error ? `<div class="td-meta-row"><span style="color:var(--red);word-break:break-word;" data-i18n-skip>${esc(it.error)}</span></div>` : '';
    parts.push(`<div class="td-card failed-run">
      <div class="td-card-top">
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          <span class="td-pill failed">失败</span>
          <span class="td-pill canceled">${_kindBadgeLabel(it.kind)}</span>
          <span class="td-card-title" data-i18n-skip>${esc(it.title)}</span>
        </div>
        <div class="td-ops">
          <button type="button" class="btn btn-sm btn-blue" title="重新排队到队尾" onclick="retryQueueTask('${esc(it.id)}')">重试</button>
          <button type="button" class="btn btn-sm btn-red" title="从队列移除" onclick="removeQueueTask('${esc(it.id)}')">删除</button>
        </div>
      </div>
      ${errMsg}
      ${failedOutName ? `<div class="td-meta-row"><span class="mono" data-i18n-skip title="输出文件名">输出：${esc(failedOutName)}</span></div>` : ''}
      ${failedPrompt ? `<div class="td-prompt" data-i18n-skip>${esc(failedPrompt.slice(0, 160))}</div>` : ''}
    </div>`);
  });

  if (!parts.length) {
    listEl.innerHTML = '<div class="empty-stage" style="padding:28px 16px;"><div style="font-weight:700;color:var(--ink-2);">当前没有运行或排队中的批量任务</div><div class="sub">可在左侧设置「连跑次数」与「种子策略」批量抽卡，或点击「+ 加入队列」连续排单。</div></div>';
  } else {
    listEl.innerHTML = parts.join('');
  }
}

async function toggleQueuePause() {
  try {
    const res = await apiJson('/api/queue/pause', { method: 'POST', body: JSON.stringify({ paused: !queueSnap?.paused }) });
    if (res.queue) applyQueueSnapshot(res.queue);
    if (!res.paused && (res.queue?.active || (res.queue?.pending_count || 0) > 0) && !sseSource) {
      startTaskWatch(true);
    }
    toast(res.paused ? '已暂停后续排队（当前任务完成后停止）' : '已恢复批量队列执行');
  } catch (err) { toast(err.message); }
}

async function reorderPendingTask(id, direction) {
  try {
    const res = await apiJson(`/api/queue/${encodeURIComponent(id)}/reorder`, {
      method: 'POST',
      body: JSON.stringify({ direction })
    });
    if (res.queue) applyQueueSnapshot(res.queue);
  } catch (err) { toast(err.message); }
}

async function removeQueueTask(id) {
  let activeId = '';
  try { activeId = String(queueSnap?.active?.id || queueSnap?.active_id || ''); } catch {}
  const isActive = !!activeId && String(id) === activeId;
  const question = isActive
    ? I18n.text('确定停止当前正在运行的任务？')
    : I18n.text('确定从批量队列中移除该任务？');
  if (!(await appConfirm(question, { confirmText: isActive ? I18n.text('停止当前') : I18n.text('删除'), danger: true }))) return;
  try {
    const res = await apiJson(`/api/queue/${encodeURIComponent(id)}`, { method: 'DELETE' });
    if (res?.queue) applyQueueSnapshot(res.queue);
    else if (res && Array.isArray(res.pending)) applyQueueSnapshot(res);
    toast(res?.action === 'canceling_active' ? '正在停止当前运行任务...' : (res?.action === 'deleted_failed' ? '已删除失败任务' : '已移出批量队列'));
  } catch (err) { toast(err.message); }
}

async function retryQueueTask(id) {
  try {
    const res = await apiJson(`/api/queue/${encodeURIComponent(id)}/retry`, { method: 'POST' });
    if (res?.queue) applyQueueSnapshot(res.queue);
    toast('已重新排队到队尾');
    if (!sseSource) startTaskWatch(true);
  } catch (err) { toast(err.message); }
}

async function clearPendingQueue() {
  if (!(queueSnap?.pending_count > 0)) return toast('当前没有待跑任务');
  if (!(await appConfirm(I18n.text('确定清空全部排队中的待跑任务？'), { confirmText: I18n.text('删除'), danger: true }))) return;
  try {
    const res = await apiJson('/api/queue/clear', { method: 'POST' });
    if (res.queue) applyQueueSnapshot(res.queue);
    toast(`已清空 ${res.cleared || 0} 条待跑任务`);
  } catch (err) { toast(err.message); }
}

function debouncedLoadHistory() {
  clearTimeout(historySearchTimer);
  historySearchTimer = setTimeout(loadHistoryList, 200);
}

async function loadHistoryList() {
  try {
    // T6: always fetch the full history list (router only supports ?kind=); legacy drawer filters
    // (kind/status/search) are applied client-side for display while shell queries read full data.
    const data = await apiJson('/api/history?limit=200');
    historyItemsAll = Array.isArray(data.items) ? data.items : [];
    const kind = document.getElementById('thKindFilter')?.value || '';
    const status = (document.getElementById('thStatusFilter')?.value || '').toLowerCase();
    const search = (document.getElementById('thSearchInput')?.value || '').trim();
    const q = search.toLowerCase();
    historyItems = historyItemsAll.filter(it => {
      if (!it) return false;
      if (kind && String(it.kind || '') !== kind) return false;
      if (status && status !== 'all' && String(it.status || '').toLowerCase() !== status) return false;
      if (q) {
        const txt = [it.id, it.title, it.prompt, it.output_name, it.output_rel, it.error].filter(Boolean).join(' ').toLowerCase();
        if (!txt.includes(q)) return false;
      }
      return true;
    });
    const hCntEl = document.getElementById('tdCntHistory');
    if (hCntEl) {
      const tot = Number(data.total ?? historyItemsAll.length);
      hCntEl.textContent = String(tot);
      hCntEl.classList.toggle('idle', tot === 0);
    }
    const validIds = new Set(historyItems.map(x => x.id));
    historySelected = new Set([...historySelected].filter(id => validIds.has(id)));
    renderHistoryPane();
    emitAppEvent('history-change', { counts: getHistoryCounts() });
  } catch {}
}

function toggleHistorySelectAll(checked) {
  historySelected.clear();
  if (checked) historyItems.forEach(it => historySelected.add(it.id));
  renderHistoryPane();
}

function toggleHistorySelectOne(id, checked) {
  if (checked) historySelected.add(id);
  else historySelected.delete(id);
  const selAll = document.getElementById('thSelAll');
  if (selAll) selAll.checked = historyItems.length > 0 && historyItems.every(it => historySelected.has(it.id));
}

function _historyParamsTableHtml(params) {
  if (!params || typeof params !== 'object') return '';
  const keys = [
    'checkpoint', 'lora', 'lora_strength', 'swap_engine', 'video_submode', 'aspect', 'mp', 'megapixels',
    'seconds', 'duration_mode', 'sampler', 'steps', 'cfg', 'seed', 'out_name',
    'upscaler', 'scale', 'quant', 'detail', 'interval', 'color_fix', 'batch_size', 'overlap', 'tile', 'tile_overlap', 'noise',
  ];
  const rows = [];
  keys.forEach(k => {
    const v = params[k];
    if (v !== undefined && v !== null && v !== '') {
      rows.push(`<tr><td class="mono" data-i18n-skip>${esc(k)}</td><td class="mono" data-i18n-skip>${esc(typeof v === 'object' ? JSON.stringify(v) : String(v))}</td></tr>`);
    }
  });
  if (!rows.length) return '';
  return `<details class="fold" style="padding:4px 8px;"><summary style="font-size:11.5px;">查看完整参数</summary><table class="td-kv">${rows.join('')}</table></details>`;
}

function renderHistoryPane() {
  const listEl = document.getElementById('tdHistoryList');
  if (!listEl) return;
  const selAll = document.getElementById('thSelAll');
  if (selAll) selAll.checked = historyItems.length > 0 && historyItems.every(it => historySelected.has(it.id));

  if (!historyItems.length) {
    listEl.innerHTML = '<div class="empty-stage" style="padding:28px 16px;"><div style="font-weight:700;color:var(--ink-2);">暂无历史任务记录</div><div class="sub">完成的生图、生视频与换人任务会自动持久化到这里，支持回看与重跑。</div></div>';
    return;
  }

  listEl.innerHTML = historyItems.map(it => {
    const st = it.status || 'done';
    const checked = historySelected.has(it.id) ? 'checked' : '';
    const srcTag = it.source === 'mcp' ? '<span class="td-pill mcp" data-i18n-skip>LAN MCP</span>' : '';
    const outPath = it.output_path || it.result?.path || '';
    const isImgOut = /\.(png|jpe?g|webp)$/i.test(it.output_rel || it.output_name || it.result_url || '');
    const canLastFrame = st === 'done' && ['video', 'swap', 'upscale'].includes(it.kind) && !isImgOut && (it.output_rel || it.output_name);
    const thumbHtml = (st === 'done' && it.result_url)
      ? ((it.kind === 'image' || (it.kind === 'upscale' && /\.(png|jpe?g|webp)$/i.test(it.output_name || it.result_url || '')))
          ? `<a href="${esc(it.result_url)}" target="_blank" rel="noopener"><img class="td-thumb" src="${esc(it.result_url)}" loading="lazy" /></a>`
          : `<video class="td-thumb" src="${esc(it.result_url)}" muted preload="metadata"></video>`)
      : '';
    const timeTxt = (it.finished_at || it.created_at || '').replace('T', ' ').slice(5, 16);
    const histSeed = _queueTaskSeed(it);
    const seedTxt = histSeed >= 0 ? `seed=${histSeed}` : '随机种子';
    const histOutName = _queueTaskOutName(it);
    const histPrompt = _queueTaskPrompt(it);
    return `<div class="td-card">
      <div class="td-card-top">
        <div style="display:flex;align-items:flex-start;gap:7px;min-width:0;flex:1;">
          <input type="checkbox" ${checked} style="margin-top:3px;width:auto;" onchange="toggleHistorySelectOne('${esc(it.id)}', this.checked)" />
          <div style="display:flex;flex-direction:column;gap:4px;min-width:0;flex:1;">
            <div style="display:flex;align-items:center;gap:5px;flex-wrap:wrap;">
              <span class="td-pill ${esc(st)}">${_statusBadgeLabel(st)}</span>
              <span class="td-pill canceled">${_kindBadgeLabel(it.kind)}</span>
              ${srcTag}
              <span class="td-card-title" data-i18n-skip>${esc(it.title)}</span>
            </div>
            <div class="td-meta-row">
              <span class="mono" data-i18n-skip>${esc(timeTxt)}</span>
              ${it.elapsed_text ? `<span data-i18n-skip>${esc(it.elapsed_text)}</span>` : ''}
              <span class="mono" data-i18n-skip>${esc(seedTxt)}</span>
              ${histOutName ? `<span class="mono" data-i18n-skip title="输出文件名">输出：${esc(histOutName)}</span>` : (it.output_rel ? `<span class="mono" data-i18n-skip>${esc(it.output_rel)}</span>` : '')}
            </div>
          </div>
        </div>
        ${thumbHtml}
      </div>
      ${histPrompt ? `<div class="td-prompt" data-i18n-skip>${esc(histPrompt.slice(0, 180))}</div>` : ''}
      ${it.error ? `<div class="td-err" data-i18n-skip>${esc(it.error)}</div>` : ''}
      <div class="td-ops">
        <button type="button" class="btn btn-sm btn-blue" onclick="rerunHistoryTask('${esc(it.id)}')">直接重跑</button>
        <button type="button" class="btn btn-sm" onclick="prefillFromHistory('${esc(it.id)}')">回填修改</button>
        ${canLastFrame ? `<button type="button" class="btn btn-sm" data-kind="${esc(it.kind)}" data-rel="${esc(it.output_rel || it.output_name)}" data-path="${esc(outPath)}" onclick="extractLastFrameToVideo(this.dataset.kind, this.dataset.rel, this.dataset.path)">尾帧续拍</button>` : ''}
        ${(st === 'done' && outPath) ? `<button type="button" class="btn btn-sm" onclick="handoffHistoryToUpscale('${esc(it.id)}')">2× 超分</button>` : ''}
        ${(st === 'done' && it.result_url) ? `<a class="btn btn-sm" href="${esc(it.result_url)}" download>下载</a>` : ''}
        <button type="button" class="btn btn-sm" onclick="deleteHistoryTask('${esc(it.id)}')">删除</button>
      </div>
      ${_historyParamsTableHtml(it.params)}
    </div>`;
  }).join('');
}

async function rerunHistoryTask(id) {
  try {
    const res = await apiJson(`/api/history/${encodeURIComponent(id)}/rerun`, { method: 'POST' });
    if (res.queue) applyQueueSnapshot(res.queue);
    if (!sseSource) startTaskWatch(true);
    switchTaskDrawerTab('queue');
    toast('已按原参数重新加入批量队列');
  } catch (err) { toast(err.message); }
}

function handoffHistoryToUpscale(id) {
  const it = historyItems.find(x => x.id === id);
  const outPath = it?.output_path || it?.result?.path || '';
  if (!it || !outPath) return toast('未找到该历史成片路径');
  state.upscale.inputPath = outPath;
  state.upscale.inputUrl = it.result_url || '';
  state.upscale.inputName = it.output_name || _shotBaseName(outPath);
  state.upscale.inputMediaType = /\.(png|jpe?g|webp)$/i.test(state.upscale.inputName) ? 'image' : 'video';
  state.upscale.inputMeta = null;
  renderUpscaleDrops();
  setTask('upscale');
  closeTaskDrawer();
  toast('已载入至「高清超分」');
}

function prefillFromHistory(id) {
  const it = historyItems.find(x => x.id === id);
  if (!it || !it.params) return toast('该历史记录缺少可回填参数');
  applyMetaParamsToWorkspace(it.kind, it.params);
  closeTaskDrawer();
  toast('已将历史参数回填到工作台');
}

async function deleteHistoryTask(id) {
  if (!(await appConfirm(I18n.text('确定删除这条历史任务记录？'), { confirmText: I18n.text('删除'), danger: true }))) return;
  try {
    await apiJson(`/api/history/${encodeURIComponent(id)}`, { method: 'DELETE' });
    historySelected.delete(id);
    await loadHistoryList();
    toast('已删除历史记录');
  } catch (err) { toast(err.message); }
}

async function deleteSelectedHistory() {
  const ids = [...historySelected];
  if (!ids.length) return toast('请先勾选要删除的历史记录');
  if (!(await appConfirm(I18n.text(`确定删除所选 ${ids.length} 条历史记录？`), { confirmText: I18n.text('删除'), danger: true }))) return;
  try {
    await apiJson('/api/history/delete-many', { method: 'POST', body: JSON.stringify({ ids }) });
    historySelected.clear();
    await loadHistoryList();
    toast('已完成批量删除');
  } catch (err) { toast(err.message); }
}

async function clearAllHistory() {
  // T9: clear is a full-history action; the legacy drawer's client-side filters may leave
  // historyItems empty while real history exists in historyItemsAll. Never gate the API on the
  // filtered view. Keep historyItemsAll as the primary source (fallback only before first load).
  const allHistory = Array.isArray(historyItemsAll) ? historyItemsAll : historyItems;
  if (!allHistory.length) return toast('当前没有历史记录');
  if (!(await appConfirm(I18n.text('确定清空全部历史任务记录？该操作不可恢复。'), { confirmText: I18n.text('删除'), danger: true }))) return;
  try {
    await apiJson('/api/history/clear', { method: 'POST', body: JSON.stringify({ confirm: true }) });
    historySelected.clear();
    await loadHistoryList();
    toast('已清空全部历史任务');
  } catch (err) { toast(err.message); }
}

let _swapPipState = null;
async function toggleSwapPip() {
  if (document.pictureInPictureElement) {
    await document.exitPictureInPicture().catch(() => {});
    return;
  }
  const isXray = !document.getElementById('sw-xray-box')?.classList.contains('hidden');
  const vOrig = document.getElementById(isXray ? 'vidXrayOrig' : 'vidCurtOrig');
  const vOut = document.getElementById(isXray ? 'vidXrayOut' : 'vidCurtOut');
  if (!vOrig || !vOut || !vOut.src) return toast('请先加载对比视频');

  const probeCvs = document.createElement('canvas');
  const probeVid = document.createElement('video');
  if (typeof probeCvs.captureStream !== 'function' || typeof probeVid.requestPictureInPicture !== 'function') {
    return toast('当前浏览器不支持画中画小窗');
  }

  if (!_swapPipState) {
    const cvs = probeCvs;
    const pipVid = probeVid;
    pipVid.muted = true;
    pipVid.playsInline = true;
    pipVid.addEventListener('leavepictureinpicture', () => {
      if (_swapPipState) _swapPipState.active = false;
    });
    _swapPipState = { cvs, ctx: cvs.getContext('2d'), pipVid, active: false };
  }
  const { cvs, ctx, pipVid } = _swapPipState;
  cvs.width = vOut.videoWidth || vOrig.videoWidth || 720;
  cvs.height = vOut.videoHeight || vOrig.videoHeight || 1280;
  _swapPipState.active = true;

  const drawLoop = () => {
    if (!_swapPipState || !_swapPipState.active) return;
    const modeXray = !document.getElementById('sw-xray-box')?.classList.contains('hidden');
    const vo = document.getElementById(modeXray ? 'vidXrayOrig' : 'vidCurtOrig');
    const vn = document.getElementById(modeXray ? 'vidXrayOut' : 'vidCurtOut');
    ctx.fillStyle = '#0F172A';
    ctx.fillRect(0, 0, cvs.width, cvs.height);
    if (modeXray) {
      const aOrig = Number(document.getElementById('xrayOrigRange')?.value ?? 100) / 100;
      const aOut = Number(document.getElementById('xrayOutRange')?.value ?? 50) / 100;
      if (vo && vo.readyState >= 2) { ctx.globalAlpha = aOrig; ctx.drawImage(vo, 0, 0, cvs.width, cvs.height); }
      if (vn && vn.readyState >= 2) { ctx.globalAlpha = aOut; ctx.drawImage(vn, 0, 0, cvs.width, cvs.height); }
      ctx.globalAlpha = 1;
    } else {
      if (vo && vo.readyState >= 2) ctx.drawImage(vo, 0, 0, cvs.width, cvs.height);
      const pct = parseFloat(document.getElementById('curtLine')?.style.left || '50') / 100;
      const sx = Math.round(cvs.width * pct);
      if (vn && vn.readyState >= 2 && sx < cvs.width) {
        ctx.save();
        ctx.beginPath();
        ctx.rect(sx, 0, cvs.width - sx, cvs.height);
        ctx.clip();
        ctx.drawImage(vn, 0, 0, cvs.width, cvs.height);
        ctx.restore();
      }
      ctx.fillStyle = '#FFFFFF';
      ctx.fillRect(sx - 1, 0, 2, cvs.height);
    }
    requestAnimationFrame(drawLoop);
  };
  drawLoop();
  if (!pipVid.srcObject) pipVid.srcObject = cvs.captureStream(30);
  await pipVid.play().catch(() => {});
  if (vOut.paused) { vOut.play().catch(() => {}); }
  await pipVid.requestPictureInPicture().catch(err => {
    _swapPipState.active = false;
    toast('小窗打开失败：' + err.message);
  });
}

function toggleSwapFullscreen() {
  const isXray = !document.getElementById('sw-xray-box')?.classList.contains('hidden');
  const target = isXray
    ? document.querySelector('#sw-xray-box .xray-box')
    : document.getElementById('sw-curt-box');
  if (!target) return;
  if (document.fullscreenElement) {
    document.exitFullscreen().catch(() => {});
  } else if (target.requestFullscreen) {
    target.requestFullscreen().catch(() => {});
  }
}

function initSwapSeekSync() {
  [['vidCurtOrig', 'vidCurtOut'], ['vidXrayOrig', 'vidXrayOut']].forEach(([origId, outId]) => {
    const vOrig = document.getElementById(origId);
    const vOut = document.getElementById(outId);
    if (!vOrig || !vOut || vOut._fullSyncBound) return;
    vOut._fullSyncBound = true;

    const syncTime = () => {
      if (Math.abs(vOrig.currentTime - vOut.currentTime) > 0.04) {
        try { vOrig.currentTime = vOut.currentTime; } catch {}
      }
    };
    vOut.addEventListener('play', () => { syncTime(); vOrig.play().catch(() => {}); });
    vOut.addEventListener('pause', () => { vOrig.pause(); syncTime(); });
    vOut.addEventListener('seeking', syncTime);
    vOut.addEventListener('seeked', syncTime);
    vOut.addEventListener('ratechange', () => { vOrig.playbackRate = vOut.playbackRate; });
  });
}

function setSwapStage(m) {
  const prevIds = !document.getElementById('sw-xray-box')?.classList.contains('hidden')
    ? ['vidXrayOut', 'vidXrayOrig']
    : (!document.getElementById('sw-curt-box')?.classList.contains('hidden')
        ? ['vidCurtOut', 'vidCurtOrig']
        : ['vidSwapOut', 'vidSwapOrig']);
  let curTime = 0;
  let wasPlaying = false;
  for (const id of prevIds) {
    const v = document.getElementById(id);
    if (v && v.src) {
      if (v.currentTime > 0) curTime = v.currentTime;
      if (!v.paused && !v.ended) wasPlaying = true;
      break;
    }
  }
  pauseAllStageVideos();
  document.getElementById('swm-side')?.classList.toggle('active', m === 'side');
  document.getElementById('swm-curt')?.classList.toggle('active', m === 'curtain');
  document.getElementById('swm-xray')?.classList.toggle('active', m === 'xray');
  document.getElementById('sw-side-box')?.classList.toggle('hidden', m !== 'side');
  document.getElementById('sw-curt-box')?.classList.toggle('hidden', m !== 'curtain');
  document.getElementById('sw-xray-box')?.classList.toggle('hidden', m !== 'xray');
  if (m === 'xray') updateXrayOpacity();
  initSwapSeekSync();
  const nextIds = m === 'xray'
    ? ['vidXrayOrig', 'vidXrayOut']
    : (m === 'curtain' ? ['vidCurtOrig', 'vidCurtOut'] : ['vidSwapOrig', 'vidSwapOut']);
  nextIds.forEach(id => {
    const v = document.getElementById(id);
    if (v && v.src) {
      try { if (Number.isFinite(curTime)) v.currentTime = curTime; } catch {}
      if (wasPlaying) v.play().catch(() => {});
    }
  });
}

function updateXrayOpacity(triggerEl) {
  const root = (triggerEl && triggerEl.closest) ? triggerEl.closest('#sw-xray-box') : document.getElementById('sw-xray-box');
  if (!root) return;
  const origPct = Number(root.querySelector('#xrayOrigRange')?.value ?? 100);
  const outPct = Number(root.querySelector('#xrayOutRange')?.value ?? 50);
  const vOrig = root.querySelector('#vidXrayOrig');
  const vOut = root.querySelector('#vidXrayOut');
  if (vOrig) vOrig.style.opacity = String(origPct / 100);
  if (vOut) vOut.style.opacity = String(outPct / 100);
  ['#xrayOrigVal', '#xrayOrigCap'].forEach(sel => { const el = root.querySelector(sel); if (el) el.textContent = origPct + '%'; });
  ['#xrayOutVal', '#xrayOutCap'].forEach(sel => { const el = root.querySelector(sel); if (el) el.textContent = outPct + '%'; });
}

function resetXrayOpacity(which, triggerEl) {
  const root = (triggerEl && triggerEl.closest) ? triggerEl.closest('#sw-xray-box') : document.getElementById('sw-xray-box');
  if (!root) return;
  const target = root.querySelector(which === 'orig' ? '#xrayOrigRange' : '#xrayOutRange');
  if (target) target.value = which === 'orig' ? '100' : '50';
  updateXrayOpacity(root);
}

function dragCurt(e) {
  const boxEl = document.getElementById('sw-curt-box');
  if (!boxEl) return;
  const box = boxEl.getBoundingClientRect();
  if (!box || box.width <= 0) return;
  const cy = e.touches ? e.touches[0].clientY : e.clientY;
  // Ignore pointer/touch events on the native bottom video control bar so scrubbing/seeking never moves the curtain.
  if (Number.isFinite(cy) && (box.bottom - cy) < 54) return;
  const cx = e.touches ? e.touches[0].clientX : e.clientX;
  const p = Math.max(4, Math.min(96, ((cx - box.left) / box.width) * 100));
  document.getElementById('curtTop').style.clipPath = `inset(0 0 0 ${p}%)`;
  document.getElementById('curtLine').style.left = p + '%';
}

function syncPlaySwap(play) {
  const isCurtain = !document.getElementById('sw-curt-box')?.classList.contains('hidden');
  const isXray = !document.getElementById('sw-xray-box')?.classList.contains('hidden');
  const activeIds = isXray ? ['vidXrayOrig', 'vidXrayOut'] : (isCurtain ? ['vidCurtOrig', 'vidCurtOut'] : ['vidSwapOrig', 'vidSwapOut']);
  const allSwapIds = ['vidSwapOrig', 'vidSwapOut', 'vidCurtOrig', 'vidCurtOut', 'vidXrayOrig', 'vidXrayOut'];
  allSwapIds.filter(id => !activeIds.includes(id)).forEach(id => {
    const v = document.getElementById(id); if (v) { try { v.pause(); } catch {} }
  });
  activeIds.forEach(id => {
    const v = document.getElementById(id);
    if (v && v.src) { if (play) v.play().catch(() => {}); else v.pause(); }
  });
}

function syncResetSwap() {
  ['vidSwapOrig', 'vidSwapOut', 'vidCurtOrig', 'vidCurtOut', 'vidXrayOrig', 'vidXrayOut'].forEach(id => {
    const v = document.getElementById(id);
    if (v) { try { v.pause(); v.currentTime = 0; } catch {} }
  });
}
async function openOutputFolder() {
  let dir = '';
  try {
    const item = activeStageItem;
    const p = item && (item.path || item.output_path) ? String(item.path || item.output_path) : '';
    if (p) dir = p.replace(/[\\/][^\\/]+$/, '');
  } catch {}
  const invoke = window.__TAURI__?.core?.invoke || window.__TAURI__?.invoke;
  let lastErr = null;
  if (dir && typeof invoke === 'function') {
    try { await invoke('api_open_folder', { path: dir }); return; } catch (err) { lastErr = err; }
  }
  try {
    await apiJson('/api/open-folder', { method: 'POST', body: JSON.stringify(dir ? { path: dir } : {}) });
  } catch (err) {
    const msg = (err && (err.message || err.detail)) || (lastErr && (lastErr.message || String(lastErr))) || '未知错误';
    toast('打开输出目录失败：' + msg);
  }
}

function renderGpuOptions(selEl, gpus, activeDev) {
  if (!selEl) return;
  const list = Array.isArray(gpus) ? gpus : [];
  if (!list.length) {
    selEl.innerHTML = `<option value="0">自动默认 (GPU #0)</option>`;
    selEl.value = '0';
    return;
  }
  selEl.innerHTML = list.map(g => {
    const ccStr = g.gpu_cc ? `sm_${g.gpu_cc}` : 'CUDA';
    const tag = g.is_blackwell ? ' · Blackwell' : (g.cc_supported === false ? ' · sm<86' : '');
    return `<option value="${g.index}" data-i18n-skip>GPU #${g.index} · ${esc(g.name)} (${g.vram_total_gb} GB · ${ccStr}${tag})</option>`;
  }).join('');
  selEl.value = list.some(g => g.index === activeDev) ? String(activeDev) : String(list[0].index);
}

async function onSwitchGpuDevice(rawVal, opts = {}) {
  const selEls = [document.getElementById('cfgGpuSel'), document.getElementById('mgrGpuSel')].filter(Boolean);
  const dev = Math.max(0, Number(rawVal) || 0);
  try {
    await apiJson('/api/settings', { method: 'POST', body: JSON.stringify({ gpu_device: dev }) });
    await loadStatus();
    mgrPrec = appStatus?.env?.doctor?.recommended_precision || 'int4';
    if (document.getElementById('modelsModal')?.classList.contains('open')) renderModelManager();
    if (document.getElementById('settingsModal')?.classList.contains('open')) {
      if (opts.keepUnsavedSettings) refreshSettingsGpuAndVram({ keepUnsavedSettings: true });
      else fillSettingsModal();
    }
    schedulePreview(true);
    const gpuName = appStatus?.env?.doctor?.gpu_name || `GPU #${dev}`;
    toast(`已切换运行显卡：GPU #${dev} · ${I18n.protect(gpuName)}`);
  } catch (err) {
    // `onchange` already mutated the select to the failed device before this ran, so
    // revert BOTH selects to the device the backend still reports as active.
    const activeDev = String(Number(appStatus?.env?.active_gpu_device ?? appStatus?.env?.doctor?.gpu_device ?? 0) || 0);
    selEls.forEach(el => { el.value = activeDev; });
    toast(err.message);
  }
}

function onSettingsGpuChange(rawVal) {
  onSwitchGpuDevice(rawVal, { keepUnsavedSettings: true });
}

/* ================= MODEL MANAGER (BLOCK-STREAMING + REAL OOM) ================= */
// P-6: only touch innerHTML when the rendered content actually changed (poll ticks re-enter this
// function every 1.5s while the modal is open; rebuilding the whole modal thrashes DOM/media).
function _setHtmlCached(el, sig, html) {
  if (!el) return;
  if (el.__telaHtmlSig === sig && !(html && el.childElementCount === 0)) return;
  el.__telaHtmlSig = sig;
  el.innerHTML = html || '';
}
function renderModelCatalogMeta(m) {
  const bar = document.getElementById('mgrCatalogBar');
  const el = document.getElementById('mgrCatalogStatus');
  if (!el) return;
  const cm = m?.catalog_meta;
  if (!cm) {
    if (bar) bar.classList.add('hidden');
    return;
  }
  if (bar) bar.classList.remove('hidden');
  const status = String(cm.status || '');
  const source = String(cm.source || 'embedded');
  const count = Number(cm.count || (m?.catalog || []).length || 0);
  const ver = cm.version ? ` · v${cm.version}` : '';
  let line;
  if (status === 'pending' || status === 'refreshing') {
    line = I18n.t('model_catalog.loading');
  } else if ((source === 'github' || source === 'cnb') && status === 'online') {
    const src = source === 'github' ? 'GitHub' : 'CNB';
    line = I18n.t('model_catalog.current') + `${src}${ver} · ${count}${I18n.t('model_catalog.count_suffix')}`;
    if (cm.error) line += ` · ${I18n.t('model_catalog.stale_error')}`;
  } else {
    line = I18n.t('model_catalog.embedded_fallback');
  }
  el.textContent = line;
  el.title = cm.error ? String(cm.error) : '';
}

let _modelCatalogRefreshing = false;
async function refreshModelCatalog() {
  if (_modelCatalogRefreshing) return;
  _modelCatalogRefreshing = true;
  const btn = document.getElementById('mgrCatalogRefreshBtn');
  if (btn) { btn.disabled = true; btn.textContent = I18n.t('model_catalog.refreshing'); }
  try {
    const res = await apiJson('/api/model-catalog/refresh', { method: 'POST', body: JSON.stringify({}) });
    await loadStatus();
    if (document.getElementById('modelsModal')?.classList.contains('open')) renderModelManager();
    if (res?.updated) {
      const cat = res.catalog || {};
      const src = cat.source === 'cnb' ? 'CNB' : 'GitHub';
      const ver = cat.version ? ` · v${cat.version}` : '';
      const cnt = `${Number(cat.count || 0)}${I18n.t('model_catalog.count_suffix')}`;
      toast(I18n.t('model_catalog.updated') + `${src}${ver} · ${cnt}`);
    } else {
      toast(I18n.t('model_catalog.refresh_failed') + String(res?.error || ''));
    }
  } catch (e) {
    toast(I18n.t('model_catalog.refresh_failed') + String(e?.message || e));
  } finally {
    _modelCatalogRefreshing = false;
    const b = document.getElementById('mgrCatalogRefreshBtn');
    if (b) { b.disabled = false; b.textContent = I18n.t('model_catalog.refresh'); }
  }
}

let _modelCatalogWatchStarted = false;
async function watchModelCatalogRefresh() {
  if (_modelCatalogWatchStarted) return;
  const initial = appStatus?.models?.catalog_meta?.status;
  if (initial !== 'pending' && initial !== 'refreshing') return;
  _modelCatalogWatchStarted = true;
  for (let i = 0; i < 30; i++) {
    await new Promise((r) => setTimeout(r, 500));
    let res;
    try { res = await apiJson('/api/model-catalog/status'); } catch { continue; }
    const st = res?.catalog?.status || '';
    if (st === 'pending' || st === 'refreshing') continue;
    try { await loadStatus(); } catch {}
    if (document.getElementById('modelsModal')?.classList.contains('open')) {
      try { renderModelManager(); } catch {}
    }
    return;
  }
}

function renderModelManager() {
  const $ = (id) => document.getElementById(id);
  const doc = appStatus?.env?.doctor || {};
  const env = appStatus?.env || {};
  const m = appStatus?.models || {};
  const cc = doc.gpu_cc || 0;
  const vram = doc.vram_total_gb || 0;
  const ram = env.ram_total_gb || 0;
  const commitTotal = env.commit_total_gb || 0;
  const commitAvail = env.commit_avail_gb || 0;
  const gpus = env.gpus || [];
  const activeDev = Number(env.active_gpu_device ?? doc.gpu_device ?? 0);
  const cudaVis = env.cuda_visible_devices || '';
  // v0.5.0 / REQ-11：CUDA kernel-image 自检失败（缺省 true，仅 ===false 触发，旧 fixture 零回归）。
  const kernelImageBad = doc.kernel_image_ok === false;
  const kernelImageErr = doc.kernel_image_error || '';

  renderModelCatalogMeta(m);

  // Multi-GPU selector row (visible when multiple GPUs are present or CUDA_VISIBLE_DEVICES is set)
  const gpuRow = document.getElementById('mgrGpuRow');
  if (gpuRow) {
    const showGpuRow = gpus.length > 1 || !!cudaVis;
    gpuRow.classList.toggle('hidden', !showGpuRow);
    if (showGpuRow) {
      renderGpuOptions(document.getElementById('mgrGpuSel'), gpus, activeDev);
      const visEl = document.getElementById('mgrCudaVisNote');
      if (visEl) {
        visEl.textContent = cudaVis
          ? `检测到环境变量 CUDA_VISIBLE_DEVICES=${cudaVis}，设备编号已按 CUDA 可见顺序对齐`
          : `检测到 ${gpus.length} 张显卡，切换后自动重算推荐精度与显存安全线`;
      }
    }
  }

  // Precision options: 50-series gets NVFP4/INT4/INT8; 30/40-series gets INT4/INT8 (INT8 NEVER locked out!)
  const opts = doc.is_blackwell ? ['nvfp4', 'int4', 'int8'] : (doc.cc_supported ? ['int4', 'int8'] : []);
  if (opts.length && !opts.includes(mgrPrec)) mgrPrec = opts[0];

  const hwBox = $('mgrHwBox');
  // kernel-image 损坏优先显示 err 态（REQ-11 / Q4），缺省 true 不影响既有 cc_supported 逻辑。
  if (hwBox) hwBox.className = 'hw-box' + (kernelImageBad || !doc.cc_supported ? ' err' : (vram > 0 && vram <= 12 ? ' warn' : ''));
  const tVer = doc.tela_version ? ` · tela ${doc.tela_version}` : '';
  const tkTag = doc.cuda_toolkit ? ` · CUDA ${doc.cuda_toolkit}${doc.l2_hints ? ' (L2)' : ''}` : '';
  const devTag = gpus.length > 1 ? `GPU #${activeDev} · ` : '';
  const hwTitle = $('mgrHwTitle');
  if (hwTitle) hwTitle.textContent = `${devTag}${doc.gpu_name || '未检测到 GPU'} (${vram} GB · sm_${cc || '?'}${tVer}${tkTag} · 物理内存 ${ram}G / 总提交 ${commitTotal}G)`;
  const isTuringCard = doc.cc_supported && cc >= 75 && cc < 86;
  const hwDesc = $('mgrHwDesc');
  if (hwDesc) hwDesc.textContent = kernelImageBad
    ? 'CUDA kernel-image 损坏：请升级 NVIDIA 驱动或重装 tela 引擎后重试。' + (kernelImageErr ? `（${kernelImageErr}）` : '')
    : !doc.cc_supported
    ? '官方 Tela 预编译包仅支持 RTX 30/40/50 系 (sm_86+)，Turing sm_75 需自编译 tela.exe v0.5.20+。'
    : (isTuringCard
        ? 'Turing 架构 (sm_75)：tela v0.5.20+ 源码已支持编译运行，但 GitHub 官方发布包仅含 sm_86/89/120。'
        : (doc.is_blackwell
            ? 'RTX 50 系 Blackwell 架构：首选原生 NVFP4 (12.8G)，也支持 21G 魔搭直连原版 INT8 全块常驻。'
            : '支持 Tela 50 层按块流式：推荐轻量 INT4 (11.8G)，若需魔搭阿里云直连或原版画质也可自选 21G INT8！'));

  const lbls = { nvfp4: 'NVFP4 (50系首选)', int4: 'INT4 轻量通用', int8: 'INT8 原版(魔搭)' };
  const precSeg = $('mgrPrecSeg');
  if (precSeg) {
    const precSig = opts.join(',') + '|' + mgrPrec;
    _setHtmlCached(precSeg, precSig, opts.map(o =>
      `<button class="seg-item ${mgrPrec === o ? 'active' : ''}" onclick="mgrPrec='${o}';renderModelManager()">${lbls[o]}</button>`
    ).join(''));
  }

  // Honest real-hardware OOM guidance
  const note = $('mgrOomNote');
  if (note && kernelImageBad) {
    note.className = 'oom-bar err';
    _setHtmlCached(note, 'kernel|' + kernelImageErr, '<b>CUDA kernel-image 损坏</b>：请升级 NVIDIA 驱动或重装 tela 引擎（kernel_image_ok=false）。');
  } else if (note && !doc.cc_supported) {
    note.className = 'oom-bar err';
    _setHtmlCached(note, 'arch', '<b>架构不兼容</b>：需 RTX 3060 及以上显卡。');
  } else if (note) {
    const needCommit = mgrPrec === 'int8' ? 50 : 40;
    const isLowCommit = commitAvail > 0 && commitAvail < needCommit;
    note.className = 'oom-bar' + (isLowCommit ? ' err' : (vram < 20 || mgrPrec === 'int8' && vram < 24 ? ' warn' : ''));
    _setHtmlCached(note, [commitAvail, ram, vram, mgrPrec, needCommit, isLowCommit ? 1 : 0].join('|'), `
      <b>本机真实防爆评估（可用提交内存 ${commitAvail} GB / 物理内存 ${ram} GB / 显存 ${vram} GB）</b><br/>
      • <b>50层分块流式</b>：${mgrPrec === 'int8' ? '21G INT8 原版在 <24G 显存卡上自动按块流式卸载，不会因权重体积直接 OOM；' : '11.8–12.8G 轻量底座在 16G+ 显存可全块常驻，6–12G 卡自动流式卸载；'}<br/>
      • <b>真正会 OOM 的两处</b>：① 系统总提交内存（物理+虚拟）低于 ~${needCommit} GB（${isLowCommit ? '⚠️ 当前偏低，请设大虚拟内存或在设置开启 text=int4' : '✓ 当前提交内存充裕'}）；② 长视频/高像素单次激活显存（本中台已默认开启自动滑窗保护）。
    `);
    note.className = 'oom-bar' + (isLowCommit ? ' err' : (vram < 20 || mgrPrec === 'int8' && vram < 24 ? ' warn' : ''));
  }

  // Env warnings + FFmpeg status bar
  const issues = [];
  if (!env.cublas_ok) issues.push('缺少 CUDA 运行库');
  if (!env.ffmpeg_ok) issues.push('缺少完整 FFmpeg');
  if (env.driver?.driver_ok === false) issues.push(env.driver.driver_warn || 'NVIDIA 驱动过旧');
  const warnBox = $('mgrEnvWarn');
  if (warnBox) warnBox.classList.toggle('hidden', issues.length === 0);
  const warnTxt = $('mgrEnvWarnTxt');
  if (issues.length && warnTxt) warnTxt.textContent = '环境提示：' + issues.join(' · ');

  const ffTxt = document.getElementById('mgrFfmpegStatus');
  if (ffTxt) {
    if (env.ffmpeg_ok && env.ffmpeg_full_build && env.ffmpeg_in_path) {
      ffTxt.innerHTML = `✅ FFmpeg 完整版已就绪并已写入 PATH（<span class="mono" data-i18n-skip>${esc(env.ffmpeg_version || 'GPL')}</span>）`;
    } else if (env.ffmpeg_ok) {
      ffTxt.textContent = env.ffmpeg_full_build
        ? '⚠ FFmpeg 尚未写入用户 PATH，请校准。'
        : '⚠ FFmpeg 配置待补齐，请校准。';
    } else {
      ffTxt.textContent = '❌ 尚未配置可用 FFmpeg（视频处理必需）';
    }
  }

  // Tela binary version check banner
  const telaVerBox = document.getElementById('mgrTelaVerNote');
  const telaVerTxt = document.getElementById('mgrTelaVerTxt');
  const tCaps = doc.tela_caps || {};
  if (telaVerBox && telaVerTxt) {
    const showUpgrade = !!tCaps.needs_upgrade && !!doc.tela_version;
    telaVerBox.classList.toggle('hidden', !showUpgrade);
    if (showUpgrade) {
      telaVerTxt.textContent = `当前本机引擎为 tela ${doc.tela_version}，建议升级 tela/bin/tela.exe 至最佳兼容版 v${tCaps.best_version || tCaps.recommended_version || '0.5.1'} 以解锁 4-bit Qwen3-VL、多视频合拍、局部重绘、RefMod 与故事板。`;
    }
  }

  // Models Dir & Drives (always reflect saved settings when unchanged by user)
  const dirInp = document.getElementById('mgrDirInput');
  const savedDir = appStatus?.config?.models_dir || '';
  if (dirInp && (!dirInp.value || dirInp.dataset.syncedDir === dirInp.value || dirInp.dataset.syncedDir !== savedDir)) {
    dirInp.value = savedDir;
    dirInp.dataset.syncedDir = savedDir;
  }
  const drivesRow = $('mgrDrivesRow');
  if (drivesRow) {
    const drivesHtml = (Array.isArray(env.drives) ? env.drives : []).map(d => {
      // 兼容两种后端结构：Python {drive,default_dir,free_gb} 与 Rust 旧版 {name,path}。
      const drive = String(d?.drive || d?.name || '');
      const defaultDir = String(d?.default_dir || d?.path || '');
      const freeGb = Number(d?.free_gb || 0);
      return `<button type="button" class="pill" data-mgr-dir="${esc(defaultDir)}">${esc(drive)} 剩余 ${freeGb}G</button>`;
    }).join('');
    _setHtmlCached(drivesRow, drivesHtml, drivesHtml);
  }
  _syncModelSourceSelects(appStatus?.config?.model_source);
  renderExtraModelDirs();

  // Resolve exact catalog IDs for current precision & playstyles (v0.5.11+ unlocks NVFP4-AWQ on Ampere/Ada sm_86+)
  const download = modelDownloadTask || appStatus?.task;
  renderDownloadSummary(download);
  const downloadStates = Object.fromEntries((download?.download_items || [])
    .filter(item => item.models_dir === savedDir)
    .map(item => [item.id, item.state]));
  const catById = Object.fromEntries((m.catalog || []).map(c => [c.id, c]));
  const teNvfp4Ok = doc.is_blackwell || (!!tCaps.text_nvfp4_ampere && (doc.gpu_cc || 0) >= 86);
  const teId = (mgrPrec === 'nvfp4' && teNvfp4Ok) ? 'qwen3vl_nvfp4_awq' : (mgrPrec === 'int4' ? 'qwen3vl_int4' : 'qwen3vl_int8');
  const coreIds = [teId, 'video_vae_int8', 'audio_vae_fp32', 'image_vae_2d'];
  const pkgDefs = [
    {
      id: 'swap', title: '视频换人 & 多参',
      sub: mgrPrec === 'nvfp4' ? 'Ref2VA NVFP4 + Pika 6步' : (mgrPrec === 'int8' ? 'Singularity v1.3 INT8 + Pika 6步' : 'Ref2VA INT4 + Pika 6步'),
      ids: [mgrPrec === 'nvfp4' ? 'dit_ref2va_nvfp4' : (mgrPrec === 'int8' ? 'dit_singularity_int8' : 'dit_ref2va_int4'), 'lora_pika_ref2va_6step']
    },
    {
      id: 'image', title: '16MP 超清生图',
      sub: (mgrPrec === 'nvfp4' && doc.is_blackwell) ? '真 H3-Image NVFP4 (6步 PDD)' : '真 H3-Image INT4 (6步 PDD)',
      ids: [(mgrPrec === 'nvfp4' && doc.is_blackwell) ? 'dit_image_nvfp4' : 'dit_image_int4']
    },
    {
      id: 'video', title: '文生视频 & 首尾帧',
      sub: (mgrPrec === 'nvfp4' ? 'FL2VA NVFP4' : (mgrPrec === 'int8' ? 'FL2VA 原版 INT8' : 'FL2VA INT4')) + ' + LightX2V 8步',
      ids: [mgrPrec === 'nvfp4' ? 'dit_fl2va_nvfp4' : (mgrPrec === 'int8' ? 'dit_fl2va_int8' : 'dit_fl2va_int4'), 'lora_lightx2v_fl2va_8step']
    },
    {
      id: 'remake', title: 'Viggle Remake 换人/编辑',
      sub: mgrPrec === 'nvfp4' ? 'Viggle NVFP4 (12.8G · 50系)' : (mgrPrec === 'int4' ? 'Viggle INT4 (11.8G · 全通用)' : 'Viggle INT8 (19.5G)'),
      ids: mgrPrec === 'nvfp4' ? ['dit_viggle_remake_swap_nvfp4', 'dit_viggle_remake_edit_nvfp4'] : (mgrPrec === 'int4' ? ['dit_viggle_remake_swap_int4', 'dit_viggle_remake_edit_int4'] : ['dit_viggle_remake_swap_int8', 'dit_viggle_remake_edit_int8'])
    },
    {
      id: 'upscale_relayvsr', title: 'RelayVSR ×2 极速超分',
      sub: '4.9G · 73帧约3s / 最低3G显存（独立或直出）',
      ids: ['relayvsr_x2_dit', 'relayvsr_x2_vae']
    },
    {
      id: 'upscale_relayvsr_x4', title: 'RelayVSR ×4 极速超分',
      sub: '4.9G · 4× 直出放大（v0.5.20+ · 配专用 Flash VAE）',
      ids: ['relayvsr_x4_dit', 'relayvsr_x4_vae']
    },
    {
      id: 'upscale_seedvr2_3b', title: 'SeedVR2 3B 质感超分',
      sub: '3.7G · 人脸纹理与 3D 时序超分 + EMA VAE',
      ids: ['seedvr2_3b_dit', 'seedvr2_ema_vae']
    },
    {
      id: 'upscale_seedvr2_7b', title: 'SeedVR2 7B Sharp 旗舰超分',
      sub: '15.8G · 自动 ConvRot INT8 / 可选 BF16',
      ids: ['seedvr2_7b_sharp_dit', 'seedvr2_ema_vae']
    },
    {
      id: 'latent_upscaler', title: 'H3 3D-Conv v1 潜空间二采',
      sub: '0.6G · 原版 3D-Conv 潜空间二采 · 自然通用 (v0.5.20+)',
      ids: ['latent_upscaler_3d_conv']
    },
    {
      id: 'latent_upscaler_lms', title: 'H3 LMS v0.1 锐度潜空间二采',
      sub: '0.6G · 社区 LMS 锐度微调版 · 边缘更清晰 (v0.5.20+)',
      ids: ['latent_upscaler_lms_v01']
    },
    {
      id: 'controlnet_v2', title: 'Fun ControlNet-Union v2',
      sub: '4.2G · 骨骼 / 深度 / Canny 结构控制 (INT8 · v0.5.20+)',
      ids: ['controlnet_union_v2_int8']
    }
  ];

  const pkgGrid = $('mgrPkgGrid');
  if (pkgGrid) {
    const pkgSig = [
      mgrPrec, doc.is_blackwell ? 1 : 0, doc.cc_supported ? 1 : 0,
      [...mgrPkgs].sort().join(','),
      (m.catalog || []).map(c => `${c.id}:${c.installed ? 1 : 0}:${c.size_gb || 0}`).join(','),
    ].join('|');
    _setHtmlCached(pkgGrid, pkgSig, pkgDefs.map(p => {
      const on = mgrPkgs.has(p.id);
      const isAddonPkg = p.id.startsWith('upscale_') || p.id.startsWith('latent_upscaler') || p.id === 'controlnet_v2';
      const pkgIds = isAddonPkg ? p.ids : [...coreIds, ...p.ids];
      const allInst = pkgIds.every(id => catById[id]?.installed);
      const missGb = pkgIds.reduce((a, id) => a + (catById[id]?.installed ? 0 : (catById[id]?.size_gb || 0)), 0);
      return `
      <div class="pkg ${on ? 'on' : ''}" data-pkg="${p.id}" onclick="togglePkg('${p.id}')">
        <div style="display:flex;justify-content:space-between;align-items:center;">
          <strong style="font-size:13.5px;">${p.title}</strong>
          <span class="badge ${allInst ? 'b-green' : (on ? 'b-blue' : '')}">${allInst ? '文件已齐' : (on ? '已选' : '未选')}</span>
        </div>
        <div class="sub">${p.sub}</div>
        <div class="mono" style="font-size:12px;font-weight:700;margin-top:2px;">${allInst ? '0 GB 待下' : '+' + missGb.toFixed(1) + ' GB'}</div>
      </div>`;
    }).join(''));
  }

  // Total pending GB
  const hasBasePkg = ['swap', 'image', 'video', 'remake'].some(id => mgrPkgs.has(id));
  const wantIds = new Set(hasBasePkg ? coreIds : []);
  pkgDefs.forEach(p => { if (mgrPkgs.has(p.id)) p.ids.forEach(id => wantIds.add(id)); });
  const missingList = [...wantIds].filter(id => catById[id] && !catById[id].installed);
  const totalGb = missingList.reduce((a, id) => a + (catById[id]?.size_gb || 0), 0);
  const dlTotal = $('mgrDlTotal');
  if (dlTotal) dlTotal.textContent = totalGb.toFixed(1) + ' GB';
  const dlCount = $('mgrDlCount');
  if (dlCount) dlCount.textContent = missingList.length ? `共 ${missingList.length} 个未安装文件（支持断点续传与防残缺校验）` : '所选组合已全部就绪！';
  const dlBtn = $('mgrDlBtn');
  if (dlBtn) dlBtn.disabled = !doc.cc_supported || missingList.length === 0;

  // Incompatible files box
  const inc = m.incompatible_dit || [];
  const incBox = $('mgrIncompatBox');
  if (incBox) incBox.classList.toggle('hidden', inc.length === 0);
  if (inc.length) {
    _setHtmlCached(incBox, 'inc|' + inc.map(x => `${x.filename}|${x.reason}`).join('\n'),
      `<b>发现 ${inc.length} 个不兼容或残缺文件（已自动隔离，不会导致渲染闪退）：</b>` +
      inc.map(x => `<div style="margin-top:4px;">• <span class="mono" data-i18n-skip>${esc(x.filename)}</span> — ${esc(x.reason)}</div>`).join(''));
  }

  // Full catalog list: sort current bundle required models to top & auto-expand when missing (#14)
  const detailsFold = document.getElementById('mgrDetailsFold');
  if (detailsFold && missingList.length > 0) detailsFold.open = true;
  const sortedCat = [...(m.catalog || [])].sort((a, b) => {
    const ar = wantIds.has(a.id) ? 0 : 1;
    const br = wantIds.has(b.id) ? 0 : 1;
    if (ar !== br) return ar - br;
    const am = a.installed ? 1 : 0;
    const bm = b.installed ? 1 : 0;
    return am - bm;
  });
  const catalogList = $('mgrCatalogList');
  if (catalogList) {
    const catalogSig = [
      [...wantIds].sort().join(','),
      sortedCat.map(c => `${c.id}:${c.installed ? 1 : 0}:${c.has_download_cache ? 1 : 0}:${downloadStates[c.id] || ''}:${c.name}:${c.category}:${c.filename}:${c.size_gb}`).join(','),
    ].join('|');
    _setHtmlCached(catalogList, catalogSig, sortedCat.map(c => {
      const isReq = wantIds.has(c.id);
      const dlState = downloadStates[c.id];
      const dlActive = ['downloading', 'verifying'].includes(dlState);
      const stateLabel = downloadStateLabels[dlState] || dlState || '未安装';
      const label = c.installed ? '已入库' : (dlActive || ['failed', 'cancelled'].includes(dlState))
        ? stateLabel : (c.has_download_cache ? '缓存待校验' : (dlState ? stateLabel : '未安装'));
      return `
    <div class="cat-row${isReq ? ' cat-req' : ''}">
      <div style="min-width:0;flex:1;">
        <div><b>${esc(c.name)}</b> ${isReq ? '<span class="badge b-amber">本组合必需</span> ' : ''}<span class="badge ${c.installed ? 'b-green' : 'b-blue'}">${esc(label)}</span></div>
        <div class="sub mono" style="overflow:hidden;text-overflow:ellipsis;">${esc(c.category)}/${esc(c.filename)} · ${c.size_gb} GB</div>
      </div>
      ${c.installed || dlActive ? '' : `<button class="btn btn-sm" onclick="downloadSingleModel('${esc(c.id)}')">单独下载</button>`}
    </div>`;
    }).join(''));
  }

  // Local quantizer INT8/BF16 DiT + Text Encoder source dropdown
  const int8Dits = (m.available_dit || []).filter(d => !d.from_fallback && (d.precision === 'int8' || d.precision === 'bf16'));
  const int8Tes = (m.available_text_encoders || []).filter(t => !t.from_fallback && t.precision === 'int8');
  const qSel = $('quantSrcSel');
  const qOpts = [
    ...int8Dits.map(d => `<option value="${esc(d.filename)}" data-cat="diffusion_models" data-i18n-skip>[DiT] ${esc(d.filename)} (${d.size_gb}G)</option>`),
    ...int8Tes.map(t => `<option value="${esc(t.filename)}" data-cat="text_encoders" data-i18n-skip>[Text] ${esc(t.filename)} (${t.size_gb}G)</option>`),
  ];
  if (qSel) _setHtmlCached(qSel, qOpts.join('') || 'empty', qOpts.length ? qOpts.join('') : `<option value="">未检测到本地 INT8/BF16 源模型</option>`);
  const qFmt = $('quantFmtSel');
  if (qFmt) qFmt.value = doc.is_blackwell ? 'nvfp4' : 'int4';
}

function togglePkg(id) {
  if (mgrPkgs.has(id)) { if (mgrPkgs.size > 1) mgrPkgs.delete(id); }
  else mgrPkgs.add(id);
  renderModelManager();
}

function openModelsHighlight(pkgId) {
  if (pkgId) mgrPkgs.add(pkgId);
  openModal('modelsModal');
  try { renderModelManager(); } catch {}
  setTimeout(() => {
    if (!pkgId) return;
    const card = document.querySelector(`#mgrPkgGrid .pkg[data-pkg="${pkgId}"]`);
    if (!card) return;
    try { card.scrollIntoView?.({ behavior: 'smooth', block: 'center' }); } catch {}
    card.classList.add('pkg-hl');
    setTimeout(() => card.classList.remove('pkg-hl'), 1700);
  }, 80);
}
function toggleAllPkgs() { mgrPkgs = new Set(['swap', 'image', 'video', 'remake', 'upscale_relayvsr', 'upscale_relayvsr_x4', 'upscale_seedvr2_3b', 'upscale_seedvr2_7b', 'latent_upscaler', 'controlnet_v2']); renderModelManager(); }

async function browseFolder(targetInputId) {
  try {
    const invoke = window.__TAURI__?.core?.invoke || window.__TAURI__?.invoke;
    let res;
    if (typeof invoke === 'function') {
      const folderPath = await invoke('api_pick_folder');
      res = folderPath ? { path: folderPath } : {};
    } else {
      res = await apiJson('/api/pick-folder', { method: 'POST', headers: { 'Accept-Language': I18n.language } });
    }
    if (res.path) document.getElementById(targetInputId).value = res.path;
  } catch {}
}

/* ===== 模型源选择器（增量需求 F-01/F-07/F-08）===== */
const MODEL_SOURCE_VALUES = ['auto', 'modelscope', 'huggingface', 'hf-mirror'];
function _syncModelSourceSelects(value) {
  const v = MODEL_SOURCE_VALUES.includes(value) ? value : 'auto';
  for (const id of ['mgrModelSource', 'cfgModelSource']) {
    const el = document.getElementById(id);
    if (el && [...el.options].some(o => o.value === v)) el.value = v;
  }
}
async function saveModelSource(value) {
  _syncModelSourceSelects(value);
  try {
    await apiJson('/api/settings', {
      method: 'POST',
      body: JSON.stringify({ model_source: value }),
    });
    if (appStatus && appStatus.config) appStatus.config.model_source = value;
    toast(I18n.text('模型源已保存'));
  } catch (err) { toast(err.message); }
}
async function refreshSourceProbe(force = true) {
  const badge = document.getElementById('mgrSourceProbeBadge');
  if (badge) badge.textContent = I18n.text('探测中...');
  try {
    const res = await apiJson('/api/probe' + (force ? '?force=1' : ''), { method: 'GET' });
    const parts = (res || []).filter(r => r.available)
      .map(r => `${r.label} ${r.latency_ms}ms ✓`);
    if (badge) badge.textContent = parts.length ? parts.join(' · ') : I18n.t('model_source.probe_failed');
  } catch {
    if (badge) badge.textContent = I18n.t('model_source.probe_failed');
  }
}

async function applyComfyDir() {
  const path = document.getElementById('mgrDirInput').value.trim();
  if (!path) return toast('请先输入或选择文件夹路径');
  try {
    // Try setup-comfyui if folder already exists, otherwise setup-newbie creates it cleanly
    let res;
    try {
      res = await apiJson('/api/setup-comfyui', { method: 'POST', body: JSON.stringify({ path }) });
      toast('已关联模型目录：' + res.models_dir);
    } catch {
      res = await apiJson('/api/setup-newbie', { method: 'POST', body: JSON.stringify({ path }) });
      toast('已创建并设置模型目录：' + res.models_dir);
    }
    await loadStatus();
    renderModelManager();
    document.getElementById('mgrDirectoryScanResult').textContent = '当前模型目录：' + res.models_dir;
  } catch (err) { toast(err.message); }
}

async function scanModelDirectory() {
  const path = document.getElementById('mgrDirInput').value.trim();
  if (!path) return toast('请先输入或选择文件夹路径');
  const result = document.getElementById('mgrDirectoryScanResult');
  result.textContent = '正在扫描目录…';
  try {
    const res = await apiJson('/api/scan-model-directory', { method: 'POST', body: JSON.stringify({ path }) });
    result.textContent = `${res.models_dir} · 已识别 ${res.installed_count} 项目录模型，${res.checkpoint_count} 个主模型`;
    if (path === appStatus?.config?.models_dir) {
      await loadStatus();
      renderModelManager();
    }
  } catch (err) { result.textContent = '扫描失败：' + err.message; }
}

function renderExtraModelDirs() {
  const dirs = Array.isArray(appStatus?.config?.extra_models_dirs) ? appStatus.config.extra_models_dirs : [];
  const summaryMap = new Map((appStatus?.models?.extra_roots_summary || []).map(item => [String(item.path || '').toLowerCase(), item]));
  const rowsHtml = dirs.length
    ? dirs.map((dirPath, idx) => {
      const info = summaryMap.get(String(dirPath || '').toLowerCase());
      const badge = info && info.exists === false
        ? `<span class="badge b-red">目录不存在</span>`
        : (info ? `<span class="badge b-green" data-i18n-skip>${info.installed_count ?? 0} 项 / ${info.checkpoint_count ?? 0} 主模型</span>` : '');
      return `<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;padding:5px 8px;border-radius:8px;background:var(--surface);border:1px solid var(--line);">
        <span class="mono sub" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1;" data-i18n-skip title="${esc(dirPath)}">${esc(dirPath)}</span>
        <div style="display:flex;align-items:center;gap:6px;flex-shrink:0;">${badge}<button type="button" class="btn btn-sm" onclick="removeExtraModelDir(${idx})">移除</button></div>
      </div>`;
    }).join('')
    : `<div class="sub">尚未添加附加模型目录</div>`;
  ['mgrExtraDirsList', 'cfgExtraDirsList'].forEach(id => {
    const el = document.getElementById(id);
    if (el) el.innerHTML = rowsHtml;
  });
}

async function addExtraModelDir(inputId = 'mgrExtraDirInput') {
  const inp = document.getElementById(inputId);
  const raw = String(inp?.value || '').trim();
  if (!raw) return toast('请先输入或选择文件夹路径');
  const cur = Array.isArray(appStatus?.config?.extra_models_dirs) ? [...appStatus.config.extra_models_dirs] : [];
  try {
    await apiJson('/api/settings', { method: 'POST', body: JSON.stringify({ extra_models_dirs: [...cur, raw] }) });
    if (inp) inp.value = '';
    await loadStatus();
    renderModelManager();
    renderExtraModelDirs();
    schedulePreview(true);
    toast('已添加附加模型目录（只读扫描已生效）');
  } catch (err) { toast(err.message); }
}

async function removeExtraModelDir(idx) {
  const cur = Array.isArray(appStatus?.config?.extra_models_dirs) ? [...appStatus.config.extra_models_dirs] : [];
  if (idx < 0 || idx >= cur.length) return;
  cur.splice(idx, 1);
  try {
    await apiJson('/api/settings', { method: 'POST', body: JSON.stringify({ extra_models_dirs: cur }) });
    await loadStatus();
    renderModelManager();
    renderExtraModelDirs();
    schedulePreview(true);
    toast('已移除附加模型目录');
  } catch (err) { toast(err.message); }
}

function _fmtBytesMb(bytesVal) {
  return `${(Math.max(0, Number(bytesVal) || 0) / (1024 * 1024)).toFixed(2)} MB`;
}

async function scanStorageDuplicates() {
  const stEl = document.getElementById('cfgDedupStatus');
  if (stEl) stEl.textContent = '正在扫描存储重复文件…';
  try {
    const res = await apiJson('/api/storage/duplicates?scope=all');
    if (stEl) {
      // 后端返回 {groups:[{files,keep,freed_bytes,sha256}],reclaimable_bytes,scope,count}；
      // 按路径归类 uploads / outputs 后汇总（每组 freed_bytes 为可释放字节，重复项数 = files-1）。
      const groups = Array.isArray(res.groups) ? res.groups : [];
      let uploadsDup = 0, uploadsBytes = 0, outputsDup = 0, outputsBytes = 0;
      for (const g of groups) {
        const n = Math.max(0, (Array.isArray(g.files) ? g.files.length : 1) - 1);
        const bytes = Number(g.freed_bytes) || 0;
        const rep = String(g.keep || (g.files && g.files[0]) || '');
        if (rep.replace(/\\/g, '/').includes('/uploads/')) { uploadsDup += n; uploadsBytes += bytes; }
        else { outputsDup += n; outputsBytes += bytes; }
      }
      const totalDup = Number(res.count) || groups.length;
      const totalBytes = Number(res.reclaimable_bytes) || (uploadsBytes + outputsBytes);
      stEl.textContent = totalDup === 0
        ? '未发现重复文件（当前存储已精简）'
        : `上传素材重复 ${uploadsDup} 项 (${_fmtBytesMb(uploadsBytes)}) · 生成结果重复 ${outputsDup} 项 (${_fmtBytesMb(outputsBytes)}) · 共可释放 ${_fmtBytesMb(totalBytes)}`;
    }
  } catch (err) {
    if (stEl) stEl.textContent = '扫描失败：' + err.message;
  }
}

async function runStorageDedup(scope = 'uploads') {
  if ((scope === 'outputs' || scope === 'all')) {
    if (!(await appConfirm(I18n.text('仅删除内容哈希完全一致的重复副本，并保留首份及队列占用中文件。确定继续？'), { confirmText: I18n.text('删除'), danger: true }))) return;
  }
  const stEl = document.getElementById('cfgDedupStatus');
  if (stEl) stEl.textContent = '正在清理重复文件…';
  try {
    const res = await apiJson('/api/storage/deduplicate', {
      method: 'POST',
      body: JSON.stringify({ scope, dry_run: false })
    });
    const skippedTxt = res.skipped_active ? `（跳过 ${res.skipped_active} 个排队占用文件）` : '';
    const msg = `已清理 ${res.deleted_count || 0} 个重复文件，释放 ${_fmtBytesMb(res.freed_bytes)}${skippedTxt}`;
    if (stEl) stEl.textContent = msg;
    if ((scope === 'outputs' || scope === 'all') && (res.deleted_count || 0) > 0 && typeof loadGallery === 'function') {
      loadGallery();
    }
    toast(msg);
  } catch (err) {
    if (stEl) stEl.textContent = '清理失败：' + err.message;
    toast(err.message);
  }
}

async function downloadSelectedBundle() {
  const path = document.getElementById('mgrDirInput').value.trim() || appStatus?.config?.models_dir || '';
  if (!path) return toast('请先填写或选择模型存放目录');
  try {
    const res = await apiJson('/api/download-bundle', {
      method: 'POST',
      body: JSON.stringify({ path, precision: mgrPrec, playstyles: [...mgrPkgs] })
    });
    closeModal('modelsModal');
    startTaskWatch();
    toast(`已加入下载队列 (${res.queued_models} 项模型)`);
  } catch (err) { toast(err.message); }
}

async function downloadSingleModel(id) {
  try {
    await apiJson('/api/download-models', { method: 'POST', body: JSON.stringify({ model_ids: [id] }) });
    // Same visibility path as bundle download: close the manager so the task banner
    // and live log panel (both outside the modal) are actually visible to the user.
    closeModal('modelsModal');
    startTaskWatch();
    toast(I18n.text('已加入下载队列') + ' · ' + id);
  } catch (err) { toast(err.message); }
}

async function fixAllEnv() {
  try {
    await apiJson('/api/fix-all-env', { method: 'POST' });
    closeModal('modelsModal');
    startTaskWatch();
  } catch (err) { toast(err.message); }
}

async function configureFfmpeg(forceUpdate = false) {
  // 方案 B（v0.5.0 / REQ-03）：先做可见性准备 + 挂事件监听，再发同步阻塞 POST。
  // 后端 fix_ffmpeg 全程 push_line 广播，旧实现「先 await 后监听」错过全部实时日志。
  closeModal('modelsModal');
  const logPanel = document.getElementById('logPanel');
  if (logPanel) logPanel.classList.remove('hidden');
  ffmpegFixPending = true; // 竞态守卫：POST 在途不得被轮询提前拆任务条
  try { startTaskWatch(); } catch (e) { /* 监听挂载失败不阻塞修复请求 */ }
  try {
    await apiJson(forceUpdate ? '/api/fix-ffmpeg?force=true' : '/api/fix-ffmpeg', { method: 'POST' });
    toast(I18n.text(forceUpdate
      ? '已启动下载最新完整版 FFmpeg 并写入用户 PATH'
      : '已开始校准 FFmpeg'));
  } catch (err) { toast(err.message); }
  finally {
    ffmpegFixPending = false; // 清守卫；下一次轮询按真实 running 状态正常收尾
    // Refresh status after the registry/process PATH write; cached status kept the stale warning.
    try { await loadStatus(); } catch {}
    try { renderModelManager(); } catch {} // 刷新 #mgrFfmpegStatus
  }
}

async function runLocalQuantize() {
  const qSel = document.getElementById('quantSrcSel');
  const src = qSel.value;
  const cat = qSel.selectedOptions[0]?.dataset?.cat || 'diffusion_models';
  const fmt = document.getElementById('quantFmtSel').value;
  if (!src) return toast('请先下载一个 INT8 原版主模型或文本编码器');
  try {
    const res = await apiJson('/api/quantize', { method: 'POST', body: JSON.stringify({ src_checkpoint: src, format: fmt, category: cat }) });
    closeModal('modelsModal');
    startTaskWatch();
    toast('开始本机压制：' + res.dst_filename);
  } catch (err) { toast(err.message); }
}

/* ================= SETTINGS MODAL ================= */
let cfgVramBudgetMode = 'recommended';

function selectVramBudgetMode(m) {
  cfgVramBudgetMode = ['low', 'recommended', 'high', 'custom'].includes(m) ? m : 'recommended';
  document.querySelectorAll('#cfgVramTierGrid .vtcard').forEach(b => {
    b.classList.toggle('active', b.dataset.mode === cfgVramBudgetMode);
  });
  const row = document.getElementById('cfgVramCustomRow');
  if (row) row.classList.toggle('hidden', cfgVramBudgetMode !== 'custom');
  updateCustomVramBadge();
}

function updateCustomVramBadge() {
  const inp = document.getElementById('cfgVramCustomGb');
  const valEl = document.getElementById('vtCusVal');
  if (!valEl) return;
  const minG = Number(appStatus?.env?.vram_presets?.min_custom_gb || 3.0);
  const v = Number(inp?.value || 0);
  valEl.textContent = v >= minG ? `${v} GB` : '自填 GB';
}

function refreshSettingsGpuAndVram(opts = {}) {
  const c = appStatus?.config || {};
  const env = appStatus?.env || {};
  const vp = env.vram_presets || {};
  const doc = env.doctor || {};
  const gpus = env.gpus || [];
  const activeDev = Number(env.active_gpu_device ?? doc.gpu_device ?? 0);
  const cudaVis = env.cuda_visible_devices || '';

  renderGpuOptions(document.getElementById('cfgGpuSel'), gpus, activeDev);
  const visEl = document.getElementById('cfgCudaVisNote');
  if (visEl) {
    visEl.textContent = cudaVis
      ? `CUDA_VISIBLE_DEVICES=${cudaVis}`
      : (gpus.length > 1 ? `共检测到 ${gpus.length} 张显卡` : '');
  }

  const totalGb = vp.vram_total_gb || doc.vram_total_gb || 0;
  const freeGb = doc.vram_free_gb || 0;
  const infoEl = document.getElementById('cfgVramCardInfo');
  if (infoEl) {
    const devPrefix = gpus.length > 1 ? `GPU #${activeDev} · ` : '';
    infoEl.textContent = totalGb > 0
      ? `${devPrefix}${doc.gpu_name || 'GPU'} · ${totalGb}G（空闲 ~${freeGb}G）`
      : '未检测到显卡';
  }
  const setTxt = (id, v) => { const el = document.getElementById(id); if (el) el.textContent = v; };
  setTxt('vtLowVal', vp.low_gb ? `${vp.low_gb} GB` : '6 GB');
  setTxt('vtRecVal', vp.recommended_gb ? `${vp.recommended_gb} GB` : '12 GB');
  setTxt('vtHighVal', vp.high_gb ? `${vp.high_gb} GB` : '16 GB');
  const minG = vp.min_custom_gb || 3.0;
  const maxG = vp.max_custom_gb || 30.5;
  setTxt('cfgVramCustomRange', `允许范围：${minG} ~ ${maxG} GB`);
  const cusInp = document.getElementById('cfgVramCustomGb');
  if (cusInp) {
    cusInp.min = String(minG);
    cusInp.max = String(maxG);
    if (!opts.keepUnsavedSettings) {
      cusInp.value = Number(c.vram_budget_custom_gb || 0) >= minG ? String(c.vram_budget_custom_gb) : String(vp.recommended_gb || '');
    } else if (cfgVramBudgetMode === 'custom') {
      const curNum = Number(cusInp.value);
      if (Number.isFinite(curNum) && curNum > maxG) cusInp.value = String(maxG);
      else if (Number.isFinite(curNum) && curNum > 0 && curNum < minG) cusInp.value = String(minG);
    }
  }
  if (!opts.keepUnsavedSettings) {
    selectVramBudgetMode(c.vram_budget_mode || 'recommended');
  } else {
    updateCustomVramBadge();
  }
  const ramInfoEl = document.getElementById('cfgRamHostInfo');
  if (ramInfoEl) {
    const rTot = env.ram_total_gb || 0;
    const rAv = env.ram_avail_gb || 0;
    ramInfoEl.textContent = rTot > 0 ? `物理内存 ${rTot}G（可用 ${rAv}G）` : '自动检测';
  }
  const ramTot = Number(env.ram_total_gb || 0);
  const maxRam = ramTot > 0 ? Math.max(128, Math.round(ramTot * 2)) : 1024;
  setTxt('cfgRamCustomRange', `4 ~ ${maxRam} GB`);
  const ramInp = document.getElementById('cfgRamCustomGb');
  if (ramInp) ramInp.max = String(maxRam);
  const tqEl = document.getElementById('cfgTextQuant');
  const caps = doc.tela_caps || {};
  const cc = Number(doc.gpu_cc || 0);
  if (tqEl) {
    for (const opt of tqEl.options) {
      if (opt.value === 'nvfp4a8') {
        opt.disabled = cc > 0 && cc < 120;
      } else if (opt.value === 'nvfp4') {
        opt.disabled = (cc > 0 && cc < 86) || (cc > 0 && cc < 120 && !caps.text_nvfp4_ampere);
      } else if (opt.value === 'w4a16') {
        opt.disabled = caps.text_w4a16 === false;
      } else {
        opt.disabled = false;
      }
    }
    if (tqEl.selectedOptions[0]?.disabled) tqEl.value = 'auto';
  }
}

function getThemePref() {
  try { return localStorage.getItem('tela.ui.theme') || 'light'; } catch { return 'light'; }
}

function resolveEffectiveTheme(pref) {
  if (pref === 'dark' || pref === 'light') return pref;
  return (window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches) ? 'dark' : 'light';
}

function syncThemeControls(pref = getThemePref()) {
  const effective = resolveEffectiveTheme(pref);
  const root = document.documentElement;
  root.classList.add('theme-switching');
  if (effective === 'dark') root.setAttribute('data-theme', 'dark');
  else root.removeAttribute('data-theme');
  void root.offsetHeight;
  requestAnimationFrame(() => root.classList.remove('theme-switching'));
  const clean = ['auto', 'light', 'dark'].includes(pref) ? pref : 'light';
  // Titlebar is the only theme entry: one icon per preference (auto / light / dark).
  document.getElementById('icoAuto')?.classList.toggle('hidden', clean !== 'auto');
  document.getElementById('icoSun')?.classList.toggle('hidden', clean === 'auto' || effective !== 'light');
  document.getElementById('icoMoon')?.classList.toggle('hidden', clean === 'auto' || effective !== 'dark');
  // The settings-page segment was removed; keep the lookup null-safe for stale caches.
  document.querySelectorAll('#cfgThemeSeg .seg-item').forEach(b => b.classList.toggle('active', b.dataset.val === clean));
  const btn = document.getElementById('btnThemeToggle');
  if (btn) {
    const key = 'theme.' + clean;
    const fallbackLabels = { auto: '跟随系统', light: '浅色模式', dark: '暗色模式' };
    const label = i18nValue(key, fallbackLabels[clean]);
    btn.setAttribute('data-title-key', key);
    btn.setAttribute('title', label);
    btn.setAttribute('aria-label', label);
  }
  // T6: sync prototype three-state segmented theme controls (system -> core 'auto').
  document.querySelectorAll('[data-theme-value],[data-theme-set]').forEach(segBtn => {
    const raw = segBtn.getAttribute('data-theme-value') || segBtn.getAttribute('data-theme-set') || '';
    const val = raw === 'system' ? 'auto' : raw;
    const on = val === clean;
    segBtn.setAttribute('aria-checked', on ? 'true' : 'false');
    segBtn.setAttribute('aria-pressed', on ? 'true' : 'false');
    segBtn.classList.toggle('active', on);
  });
}

function setTheme(pref) {
  const clean = ['auto', 'light', 'dark'].includes(pref) ? pref : 'light';
  try { localStorage.setItem('tela.ui.theme', clean); } catch {}
  syncThemeControls(clean);
  emitAppEvent('theme-change', { pref: clean, effective: resolveEffectiveTheme(clean) });
}

function toggleTheme() {
  // Preference cycle: auto -> light -> dark -> auto (never collapse system-follow into light/dark).
  const cur = getThemePref();
  const next = cur === 'auto' ? 'light' : (cur === 'light' ? 'dark' : 'auto');
  setTheme(next);
}

/* ===== UI skin state (precision | instrument-desk), orthogonal to theme/language ===== */
const UI_SKIN_STORAGE_KEY = 'tela.ui.skin';
function normalizeUiSkin(value) {
  return value === 'instrument-desk' ? 'instrument-desk' : 'precision';
}
function getUiSkin() {
  let domSkin = null;
  try { domSkin = document.documentElement.dataset.skin; } catch {}
  if (domSkin === 'precision' || domSkin === 'instrument-desk') return domSkin;
  let stored = null;
  try { stored = localStorage.getItem(UI_SKIN_STORAGE_KEY); } catch {}
  return normalizeUiSkin(stored);
}
function syncSkinControls(skin = getUiSkin()) {
  const current = normalizeUiSkin(skin);
  const seg = document.getElementById('uiSkinSeg');
  if (!seg) return;
  [['precision', 'btnSkinPrecision'], ['instrument-desk', 'btnSkinInstrument']].forEach(([value, id]) => {
    const btn = document.getElementById(id);
    if (!btn) return;
    const on = value === current;
    btn.classList.toggle('active', on);
    btn.setAttribute('aria-checked', on ? 'true' : 'false');
    btn.setAttribute('tabindex', on ? '0' : '-1');
  });
}
function setUiSkin(skin, persist = true) {
  const next = normalizeUiSkin(skin);
  let prevStored = null;
  try { prevStored = localStorage.getItem(UI_SKIN_STORAGE_KEY); } catch {}
  // K1: during a cross-shell transition html[data-skin] temporarily names the target shell while the
  // old shell DOM is still mounted. Any synchronous layout read here (getBoundingClientRect inside
  // syncLayoutStickyOffsets) would reflow the old DOM without its scoped CSS and clamp scrollTop to 0
  // before the runtime's pre-paint microtask restores data-skin. Skip that read for cross-shell
  // transitions; the runtime restores data-skin first and syncAfterShellMount re-measures the new shell.
  const renderedNow = (window.TelaShell && typeof window.TelaShell.getRenderedSkin === 'function')
    ? window.TelaShell.getRenderedSkin() : null;
  const crossShell = !!(renderedNow && renderedNow !== next);
  const docEl = document.documentElement;
  docEl.dataset.skin = next;
  if (persist) {
    try { localStorage.setItem(UI_SKIN_STORAGE_KEY, next); } catch {}
  }
  syncSkinControls(next);
  try { if (typeof syncRailWidthForSkin === 'function') syncRailWidthForSkin(); } catch {}
  if (!crossShell) {
    try { if (typeof syncLayoutStickyOffsets === 'function') syncLayoutStickyOffsets(); } catch {}
  }
  // T5: skin switching is owned by the shell runtime (same-WebView shell swap + snapshot restore).
  // The synchronous return/state contract (string, data-skin, storage, controls) stays compatible;
  // on failure the runtime restores the rendered shell's data-skin/controls and passes prevStored
  // back so the failed target is never persisted. While a real switch fetches its
  // resources, the runtime restores html[data-skin] to the rendered shell before paint (K1).
  try {
    if (window.TelaShell && typeof window.TelaShell.switch === 'function') {
      const pending = window.TelaShell.switch(next, { fromSetUiSkin: true, persist: !!persist, prevStored });
      if (pending && typeof pending.catch === 'function') pending.catch(function () {});
    }
  } catch (err) {}
  return next;
}
function handleUiSkinKeydown(e) {
  if (!e) return;
  if (e.ctrlKey || e.metaKey || e.altKey) return;
  const key = e.key;
  if (key !== 'ArrowLeft' && key !== 'ArrowRight') return;
  if (typeof e.preventDefault === 'function') e.preventDefault();
  const next = key === 'ArrowRight' ? 'instrument-desk' : 'precision';
  setUiSkin(next);
  const target = document.getElementById(next === 'instrument-desk' ? 'btnSkinInstrument' : 'btnSkinPrecision');
  if (target && typeof target.focus === 'function') { try { target.focus(); } catch {} }
}
function bindUiSkinKeyboard() {
  const seg = document.getElementById('uiSkinSeg');
  if (!seg || seg._skinKeyBound) return;
  seg._skinKeyBound = true;
  seg.addEventListener('keydown', handleUiSkinKeydown);
}
function initUiSkin() {
  let stored = null;
  try { stored = localStorage.getItem(UI_SKIN_STORAGE_KEY); } catch {}
  const skin = normalizeUiSkin(stored);
  document.documentElement.dataset.skin = skin;
  if (stored !== null && stored !== skin) {
    try { localStorage.setItem(UI_SKIN_STORAGE_KEY, skin); } catch {}
  }
  syncSkinControls(skin);
  bindUiSkinKeyboard();
  return skin;
}

let activeSettingsTab = 'models';
function switchSettingsTab(tab) {
  // Legacy 'mcp' calls land on the merged AI pane; unknown values fall back to models.
  const normalized = tab === 'mcp' ? 'ai' : tab;
  const valid = ['models', 'ai', 'support'].includes(normalized) ? normalized : 'models';
  activeSettingsTab = valid;
  document.querySelectorAll('#cfgTabs .cfg-tab').forEach(b => b.classList.toggle('active', b.dataset.tab === valid));
  ['models', 'ai', 'support'].forEach(t => {
    document.getElementById('cfgPane-' + t)?.classList.toggle('hidden', t !== valid);
  });
}

function fillSettingsModal() {
  switchSettingsTab(activeSettingsTab || 'models');
  syncThemeControls();
  const c = appStatus?.config || {};
  const env = appStatus?.env || {};
  // Model directory/source/extra-dir fields now live in 模型库; keep stale-callers safe.
  const modelsDirEl = document.getElementById('cfgModelsDir');
  if (modelsDirEl) modelsDirEl.value = c.models_dir || '';
  const persistEl = document.getElementById('cfgTelaModelsPersist');
  if (persistEl) persistEl.checked = c.tela_models_persist === true;
  _syncModelSourceSelects(c.model_source);
  document.getElementById('cfgVramPolicy').value = c.vram_policy || 'auto';
  const tqEl = document.getElementById('cfgTextQuant');
  if (tqEl) tqEl.value = c.text_quant || (c.text_int4 ? 'int4' : 'auto');
  const glEl = document.getElementById('cfgGpuLimit');
  if (glEl) glEl.value = String(c.gpu_limit || 0);
  const cfEl = document.getElementById('cfgComfyFallback');
  if (cfEl) cfEl.checked = c.comfyui_fallback !== false;
  renderExtraModelDirs();
  // FFmpeg status is rendered by renderModelManager() into #mgrFfmpegStatus.
  refreshSettingsGpuAndVram();
  const rMode = c.ram_budget_mode === 'custom' ? 'custom' : 'auto';
  const rModeEl = document.getElementById('cfgRamBudgetMode');
  if (rModeEl) rModeEl.value = rMode;
  const rCusEl = document.getElementById('cfgRamCustomGb');
  if (rCusEl) rCusEl.value = Number(c.ram_budget_custom_gb || 0) >= 4.0 ? String(c.ram_budget_custom_gb) : '';
  onRamBudgetModeChange(rMode);
  const spEl = document.getElementById('cfgSpillDir');
  if (spEl) spEl.value = c.spill_dir || '';

  document.getElementById('cfgLlmBase').value = c.llm_api_base || '';
  document.getElementById('cfgLlmKey').value = '';
  document.getElementById('cfgLlmKey').placeholder = c.has_llm_key ? '已保存 API Key（留空保持不变）' : '填写 API Key（本地 Ollama 可留空）';
  document.getElementById('cfgLlmModel').value = c.llm_model || '';
  document.getElementById('cfgLlmAuto').checked = c.llm_auto_analyze !== false;
  const pmEl = document.getElementById('cfgPreviewMode');
  if (pmEl) pmEl.value = ['auto', 'taeh3_12', 'taeh3_24', 'linear', 'off'].includes(c.preview_mode) ? c.preview_mode : 'auto';
  const qsEl = document.getElementById('cfgQueueNotifySound');
  if (qsEl) qsEl.checked = c.queue_notify_sound !== false;
  const qdEl = document.getElementById('cfgQueueNotifyDesktop');
  if (qdEl) qdEl.checked = !!c.queue_notify_desktop;
  renderQueueBehaviorFromStatus();
  document.getElementById('cfgLlmStatus').textContent = '';
  loadMcpStatus();
}

/* ================= HARDENED LAN MCP COMPUTE SETTINGS ================= */
let mcpEditableEpoch = 0;
let mcpStatusReqSeq = 0;

// Shell-switch-safe lightweight settings sync. Never calls full fillSettingsModal()
// (which resets unsaved custom VRAM/RAM choices and starts async loadMcpStatus); only re-renders
// read-only dynamic areas and keeps editable/user values + core cfgVramBudgetMode intact.
function syncSettingsModalAfterShellMount() {
  mcpEditableEpoch++;
  try { switchSettingsTab(activeSettingsTab || 'models'); } catch {}
  try { syncThemeControls(); } catch {}
  try { refreshSettingsGpuAndVram({ keepUnsavedSettings: true }); } catch {}
  try { renderExtraModelDirs(); } catch {}
  try {
    const c = appStatus?.config || {};
    const keyEl = document.getElementById('cfgLlmKey');
    if (keyEl) keyEl.placeholder = c.has_llm_key ? '已保存 API Key（留空保持不变）' : '填写 API Key（本地 Ollama 可留空）';
  } catch {}
  try { renderQueueBehaviorFromStatus(); } catch {}
  try { renderMcpSettings({ preserveEditable: true }); } catch {}
  try { selectVramBudgetMode(cfgVramBudgetMode); } catch {}
  try {
    const rMode = document.getElementById('cfgRamBudgetMode')?.value || 'auto';
    onRamBudgetModeChange(rMode);
  } catch {}
}

async function loadMcpStatus(opts = {}) {
  const reqSeq = ++mcpStatusReqSeq;
  const editableEpoch = mcpEditableEpoch;
  try {
    const data = await apiJson('/api/mcp/status');
    if (reqSeq !== mcpStatusReqSeq) return;
    mcpStatus = data;
    // If a shell switch happened while the request was in flight, never overwrite restored/user
    // editable MCP fields: only refresh read-only badge/urls/JSON.
    renderMcpSettings({ preserveEditable: !!opts.preserveEditable || editableEpoch !== mcpEditableEpoch });
  } catch {}
}

function renderMcpSettings(opts = {}) {
  const st = mcpStatus || appStatus?.mcp || {};
  const badge = document.getElementById('cfgMcpBadge');
  const urlsEl = document.getElementById('cfgMcpUrls');
  const jsonEl = document.getElementById('cfgMcpJson');
  if (badge) {
    badge.className = 'td-pill ' + (st.running ? 'done' : 'canceled');
    badge.textContent = st.running ? '运行中' : '已停止';
  }
  if (urlsEl) {
    // 后端 status 给 lan_urls[]/local_url/lan_url/last_error；未运行时 lan_urls 为空。
    const urls = (Array.isArray(st.lan_urls) && st.lan_urls.length)
      ? st.lan_urls
      : [st.local_url || st.lan_url].filter(Boolean);
    urlsEl.textContent = st.last_error
      ? ('Error: ' + st.last_error)
      : (urls.length ? ('MCP Endpoint: ' + urls.join('  |  ')) : '');
  }
  if (jsonEl) {
    // 后端给 client_config（对象），兼容旧 client_config_json（字符串）。
    if (st.client_config_json) jsonEl.textContent = st.client_config_json;
    else if (st.client_config) jsonEl.textContent = JSON.stringify(st.client_config, null, 2);
    else jsonEl.textContent = '';
  }
  if (opts && opts.preserveEditable) return;
  const enEl = document.getElementById('cfgMcpEnabled');
  const portEl = document.getElementById('cfgMcpPort');
  const tokEl = document.getElementById('cfgMcpToken');
  if (enEl) enEl.checked = !!st.enabled;
  if (portEl && st.port) portEl.value = String(st.port);
  // 后端 status 绝不回传明文 token（架构 N-12）：只显示掩码；新明文仅在轮换时一次性写入。
  if (tokEl) tokEl.value = st.masked_token || '';
}

async function applyMcpLanConfig() {
  const enabled = !!document.getElementById('cfgMcpEnabled')?.checked;
  const port = Number(document.getElementById('cfgMcpPort')?.value || 17890);
  try {
    const res = await apiJson('/api/mcp/config', {
      method: 'POST',
      body: JSON.stringify({ enabled, port })
    });
    // 后端 /api/mcp/config 返回 {ok,running,port,message}（无 mcp 包裹）；刷新完整 status 再渲染。
    await loadMcpStatus();
    toast(res.message || (enabled ? '局域网 MCP 算力服务已启动' : '局域网 MCP 算力服务已停止'));
  } catch (err) {
    await loadMcpStatus();
    toast(err.message);
  }
}

function toggleMcpTokenVisibility() {
  const el = document.getElementById('cfgMcpToken');
  const btn = document.getElementById('btnMcpToggleTok');
  if (!el) return;
  const showing = el.type === 'text';
  el.type = showing ? 'password' : 'text';
  if (btn) btn.textContent = showing ? '显示' : '隐藏';
}

async function copyMcpToken() {
  const tok = document.getElementById('cfgMcpToken')?.value || '';
  if (!tok) return toast('请先开启服务生成随机密钥');
  try {
    await navigator.clipboard.writeText(tok);
    toast('已复制 MCP 密钥');
  } catch { toast('复制失败，请手动复制'); }
}

async function copyMcpClientJson() {
  const txt = document.getElementById('cfgMcpJson')?.textContent || '';
  if (!txt) return toast('暂无配置内容');
  try {
    await navigator.clipboard.writeText(txt);
    toast('已复制 MCP 客户端配置 JSON');
  } catch { toast('复制失败，请手动复制'); }
}

async function rotateMcpToken() {
  if (!(await appConfirm(I18n.text('确定重置 MCP 密钥？旧密钥会立即失效，已连接客户端需更新密钥。'), { confirmText: I18n.text('确定'), danger: true }))) return;
  try {
    const res = await apiJson('/api/mcp/rotate-token', { method: 'POST' });
    // 后端返回 {ok,token}：先刷新状态（status 只有掩码），再把仅此一次明文回传的 token 写入密钥框。
    await loadMcpStatus();
    if (res.token) {
      const tokEl = document.getElementById('cfgMcpToken');
      if (tokEl) { tokEl.type = 'text'; tokEl.value = res.token; }
    }
    toast('已重置 MCP 密钥并实时生效');
  } catch (err) { toast(err.message); }
}

async function configureMcpFirewall(enable) {
  const port = Number(document.getElementById('cfgMcpPort')?.value || 17890);
  try {
    const res = await apiJson('/api/mcp/firewall', {
      method: 'POST',
      body: JSON.stringify({ enable: !!enable, port })
    });
    toast(res.message || (enable ? '已放行防火墙规则' : '已移除防火墙规则'));
  } catch (err) { toast(err.message); }
}

async function fetchLlmModels(btn) {
  const orig = I18n.sourceText(btn);
  btn.disabled = true; btn.textContent = '...';
  try {
    const res = await apiJson('/api/llm/models', {
      method: 'POST',
      body: JSON.stringify({ llm_api_base: document.getElementById('cfgLlmBase').value, llm_api_key: document.getElementById('cfgLlmKey').value })
    });
    document.getElementById('llmModelsDatalist').innerHTML = (res.models || []).map(m => `<option value="${esc(m)}"></option>`).join('');
    document.getElementById('cfgLlmStatus').textContent = `已拉取 ${res.models.length} 个可用模型，请在左侧输入框选择。`;
  } catch (err) { document.getElementById('cfgLlmStatus').textContent = err.message; }
  finally { btn.disabled = false; btn.textContent = orig; }
}

async function clearLlmKey() {
  try {
    await apiJson('/api/settings', {
      method: 'POST',
      body: JSON.stringify({ clear_llm_api_key: true })
    });
    const keyEl = document.getElementById('cfgLlmKey');
    if (keyEl) {
      keyEl.value = '';
      keyEl.placeholder = '填写 API Key（本地 Ollama 可留空）';
    }
    await loadStatus();
  } catch (err) { toast(err.message); }
}

async function testLlmConn(btn) {
  const orig = I18n.sourceText(btn);
  btn.disabled = true; btn.textContent = '测试中...';
  try {
    const res = await apiJson('/api/llm/test', {
      method: 'POST',
      body: JSON.stringify({
        llm_api_base: document.getElementById('cfgLlmBase').value,
        llm_api_key: document.getElementById('cfgLlmKey').value,
        llm_model: document.getElementById('cfgLlmModel').value
      })
    });
    document.getElementById('cfgLlmStatus').textContent = `✅ 连接成功：${res.model} (${res.latency_ms}ms)`;
  } catch (err) { document.getElementById('cfgLlmStatus').textContent = '❌ ' + err.message; }
  finally { btn.disabled = false; btn.textContent = orig; }
}

function onRamBudgetModeChange(modeVal) {
  const row = document.getElementById('cfgRamCustomRow');
  if (row) row.classList.toggle('hidden', modeVal !== 'custom');
}

async function saveSettings() {
  try {
    const keyVal = document.getElementById('cfgLlmKey').value.trim();
    const minG = Number(appStatus?.env?.vram_presets?.min_custom_gb || 3.0);
    const maxG = Number(appStatus?.env?.vram_presets?.max_custom_gb || 96.0);
    const rawCustomV = String(document.getElementById('cfgVramCustomGb')?.value || '').trim();
    const customGbVal = Number(rawCustomV);
    if (cfgVramBudgetMode === 'custom') {
      if (!rawCustomV || !Number.isFinite(customGbVal)) {
        switchSettingsTab('models');
        return toast('请输入有效的自定义显存数值 (GB)');
      }
      if (customGbVal < minG || customGbVal > maxG) {
        switchSettingsTab('models');
        return toast(`手动显存安全线允许范围为 ${minG} ~ ${maxG} GB`);
      }
    }
    const ramMode = document.getElementById('cfgRamBudgetMode')?.value || 'auto';
    const rawRam = String(document.getElementById('cfgRamCustomGb')?.value || '').trim();
    const ramGbVal = Number(rawRam);
    const ramTot = Number(appStatus?.env?.ram_total_gb || 0);
    const maxRam = ramTot > 0 ? Math.max(128, Math.round(ramTot * 2)) : 1024;
    if (ramMode === 'custom') {
      if (!rawRam || !Number.isFinite(ramGbVal) || ramGbVal < 4 || ramGbVal > maxRam) {
        switchSettingsTab('models');
        return toast(`手动系统内存上限允许范围为 4 ~ ${maxRam} GB`);
      }
    }
    // Q3：MCP LAN 端口由设置页专属「应用」按钮走 /api/mcp 配置流程；通用保存不再顺带写 mcp_lan_port，
    // 避免在用户不知情时热重启 MCP 服务。这里只保存通用设置字段。
    // These three fields were removed from settings; preserve their stored values instead of clearing them.
    const modelsDirEl = document.getElementById('cfgModelsDir');
    const modelSourceEl = document.getElementById('cfgModelSource');
    const persistEl = document.getElementById('cfgTelaModelsPersist');
    const payload = {
      models_dir: modelsDirEl ? modelsDirEl.value.trim() : String(appStatus?.config?.models_dir || ''),
      gpu_device: Math.max(0, Number(document.getElementById('cfgGpuSel')?.value || 0)),
      vram_policy: document.getElementById('cfgVramPolicy').value,
      vram_budget_mode: cfgVramBudgetMode,
      vram_budget_custom_gb: cfgVramBudgetMode === 'custom'
        ? customGbVal
        : (Number.isFinite(customGbVal) && customGbVal >= minG && customGbVal <= maxG ? customGbVal : 0),
      ram_budget_mode: ramMode,
      ram_budget_custom_gb: ramMode === 'custom' ? ramGbVal : (Number.isFinite(ramGbVal) && ramGbVal >= 4 && ramGbVal <= maxRam ? ramGbVal : 0),
      spill_dir: (document.getElementById('cfgSpillDir')?.value || '').trim(),
      text_quant: document.getElementById('cfgTextQuant')?.value || 'auto',
      gpu_limit: Number(document.getElementById('cfgGpuLimit')?.value || 0),
      comfyui_fallback: document.getElementById('cfgComfyFallback')?.checked !== false,
      llm_api_base: document.getElementById('cfgLlmBase').value.trim(),
      llm_api_key: keyVal || null,
      llm_model: document.getElementById('cfgLlmModel').value.trim(),
      llm_auto_analyze: document.getElementById('cfgLlmAuto').checked,
      model_source: modelSourceEl ? modelSourceEl.value : (appStatus?.config?.model_source || 'auto'),
      tela_models_persist: persistEl ? persistEl.checked === true : (appStatus?.config?.tela_models_persist === true),
      preview_mode: document.getElementById('cfgPreviewMode')?.value || 'auto',
      queue_notify_sound: document.getElementById('cfgQueueNotifySound')?.checked !== false,
      queue_notify_desktop: document.getElementById('cfgQueueNotifyDesktop')?.checked === true
    };
    await apiJson('/api/settings', { method: 'POST', body: JSON.stringify(payload) });
    closeModal('settingsModal');
    await loadStatus();
    schedulePreview(true);
    toast('设置已保存，显存安全线与内存限制已实时生效');
  } catch (err) { toast(err.message); }
}

/* ================= ABOUT & TELA ENGINE COMPATIBILITY ================= */
// v0.5.26: 打开项目自动检测 tela/bin/tela.exe 版本；缺失/可更新时弹窗提供硬件自适应下载与手动发布页入口。
let engineStatus = null;
let enginePollTimer = null;
let _engineStatusInflight = null;

function engineTr(s) {
  try { return (window.I18n && typeof window.I18n.text === 'function') ? window.I18n.text(s) : s; }
  catch { return s; }
}

async function fetchEngineStatus(force = false) {
  if (!force && _engineStatusInflight) {
    try { return await _engineStatusInflight; } catch {}
  }
  const p = (async () => {
    try {
      const st = await apiJson('/api/engine/status' + (force ? '?force=1' : ''));
      if (!st || typeof st !== 'object' || !st.status) return null;
      engineStatus = st;
      if (st.install && st.install.active) ensureEnginePolling();
      return st;
    } catch (e) {
      console.warn('[engine] status failed:', e && e.message ? e.message : e);
      return null;
    }
  })();
  if (!force) _engineStatusInflight = p;
  try { return await p; }
  finally { if (!force && _engineStatusInflight === p) _engineStatusInflight = null; }
}

function ensureEnginePolling() {
  if (enginePollTimer) return;
  let busy = false;
  enginePollTimer = setInterval(async () => {
    if (busy) return;
    busy = true;
    try {
      const st = await fetchEngineStatus(false);
      if (!st) return;
      if (document.getElementById('engineModal')?.classList.contains('open')) renderEngineModal();
      const inst = st.install || {};
      if (!inst.active) {
        if (enginePollTimer) { clearInterval(enginePollTimer); enginePollTimer = null; }
        if (inst.phase === 'done') {
          try { await loadStatus(); } catch {}
          toast(engineTr('Tela 引擎安装完成，状态已刷新'));
        } else if (inst.phase === 'error') {
          toast(engineTr('Tela 引擎安装失败：') + (inst.error || ''));
        } else if (inst.phase === 'cancelled') {
          toast(engineTr('Tela 引擎下载已取消'));
        }
        if (document.getElementById('updateModal')?.classList.contains('open')) renderUpdateModal();
      }
    } catch {} finally { busy = false; }
  }, 700);
}

async function checkEngineOnStartup(force = false) {
  if (!force && window.__engineStartupChecked) return engineStatus;
  const st = await fetchEngineStatus(force);
  if (!st) return null;
  window.__engineStartupChecked = true;
  if (st.status === 'missing' || st.status === 'update_available' || st.status === 'unknown') {
    openEngineModal();
  }
  return st;
}

function openEngineModal() {
  renderEngineModal();
  openModal('engineModal');
}

function renderEngineModal() {
  const st = engineStatus;
  const setText = (id, text) => { const el = document.getElementById(id); if (el) el.textContent = text; };
  if (!st || typeof st !== 'object') {
    setText('engineModalTitle', engineTr('检测 Tela 引擎'));
    setText('engineBadge', engineTr('检测中'));
    setText('engineSummary', engineTr('正在检测本机 tela/bin/tela.exe 与最新版本…'));
    return;
  }
  const hw = st.hardware || {};
  const inst = st.install || {};
  const status = st.status || 'unknown';
  const titles = {
    missing: '未检测到 Tela 引擎',
    update_available: '发现 Tela 引擎更新',
    unknown: '无法读取 Tela 引擎版本',
    up_to_date: 'Tela 引擎已是最新',
  };
  const badges = { missing: '未安装', update_available: '可更新', unknown: '版本未知', up_to_date: '已是最新' };
  const cardCls = { missing: 'err', update_available: 'warn', unknown: 'warn', up_to_date: 'ok' };
  const bCls = { missing: 'b-red', update_available: 'b-amber', unknown: 'b-amber', up_to_date: 'b-green' };
  setText('engineModalTitle', engineTr(titles[status] || 'Tela 引擎状态'));
  const badge = document.getElementById('engineBadge');
  if (badge) {
    badge.className = 'badge ' + (bCls[status] || '');
    badge.textContent = engineTr(badges[status] || '状态未知');
  }
  const card = document.getElementById('engineInfoCard');
  if (card) card.className = 'upd-card ' + (cardCls[status] || 'info');
  const localTxt = st.exists
    ? (st.local_version ? verLabel(st.local_version, '版本未知') : engineTr('版本未知'))
    : engineTr('未安装');
  setText('engineLocalVer', localTxt);
  setText('engineLatestVer', st.latest_version ? verLabel(st.latest_version, '--') : '--');
  const variant = hw.recommended_variant || (st.asset && st.asset.variant) || '';
  const assetName = (st.asset && st.asset.name) || hw.recommended_asset || '--';
  setText('engineAssetName', (variant ? variant + ' · ' : '') + assetName);
  setText('engineSummary', engineTr(st.summary || '引擎状态未知'));
  const hwParts = [];
  if (hw.has_gpu) {
    hwParts.push(hw.gpu_name || 'NVIDIA GPU');
    if (hw.gpu_cc) hwParts.push('sm_' + hw.gpu_cc);
    if (hw.driver_version) hwParts.push(engineTr('驱动') + ' ' + hw.driver_version);
    if (hw.driver_cuda) hwParts.push('CUDA ' + hw.driver_cuda);
  } else {
    hwParts.push(engineTr('未检测到 NVIDIA 显卡'));
  }
  setText('engineHwSummary', hwParts.join(' · '));
  setText('engineHwReason', engineTr(hw.reason || ''));
  const warnEl = document.getElementById('engineHwWarning');
  if (warnEl) {
    const warnTxt = engineTr(hw.warning || '');
    warnEl.textContent = warnTxt;
    warnEl.style.display = warnTxt ? '' : 'none';
  }
  const remoteHint = document.getElementById('engineRemoteHint');
  if (remoteHint) {
    if (st.remote_checked === false) {
      remoteHint.textContent = engineTr('无法连接 GitHub 检查最新版本，已使用内置基准版本：') + engineTr(st.remote_error || '');
      remoteHint.style.display = '';
    } else {
      remoteHint.style.display = 'none';
    }
  }
  const manual = document.getElementById('engineManualLink');
  if (manual && st.releases_url) manual.href = st.releases_url;
  const btn = document.getElementById('engineInstallBtn');
  if (btn) {
    const unsupported = hw.auto_download_supported === false;
    const active = inst.active === true;
    btn.disabled = active || unsupported;
    if (active) btn.textContent = engineTr('正在下载 / 安装…');
    else if (unsupported) btn.textContent = engineTr('当前显卡不支持自动下载');
    else if (status === 'update_available') btn.textContent = engineTr('下载并更新引擎');
    else if (status === 'up_to_date') btn.textContent = engineTr('重新安装最新版');
    else if (status === 'unknown') btn.textContent = engineTr('重新下载并安装');
    else btn.textContent = engineTr('自动下载并安装');
  }
  const checkBtn = document.getElementById('engineCheckBtn');
  if (checkBtn) checkBtn.disabled = false;
  const wrap = document.getElementById('engineProgressWrap');
  const bar = document.getElementById('engineProgressBar');
  const ptxt = document.getElementById('engineProgressText');
  const phase = inst.phase || 'idle';
  const showProgress = inst.active === true || (phase !== 'idle' && phase !== '');
  if (wrap) wrap.classList.toggle('hidden', !showProgress);
  if (showProgress) {
    const rawPct = Number(inst.percent) || 0;
    const pct = !inst.active && phase === 'done' ? 100 : Math.max(0, Math.min(100, rawPct));
    if (bar) bar.style.width = pct + '%';
    if (ptxt) {
      if (phase === 'error') ptxt.textContent = engineTr(inst.error || inst.message || '安装失败');
      else ptxt.textContent = engineTr(inst.message || '等待开始…');
    }
  }
}

async function refreshEngineStatusForce() {
  const st = await fetchEngineStatus(true);
  if (st) {
    renderEngineModal();
    if (document.getElementById('updateModal')?.classList.contains('open')) renderUpdateModal();
    toast(engineTr('已重新检测 Tela 引擎版本'));
  } else {
    toast(engineTr('检测 Tela 引擎失败，请检查网络或稍后重试'));
  }
}

async function installEngine() {
  if (!engineStatus) return;
  const hw = engineStatus.hardware || {};
  if (hw.auto_download_supported === false) {
    toast(engineTr(hw.warning || '当前显卡不支持自动下载官方预编译引擎，请前往发布页手动下载或源码编译'));
    return;
  }
  const btn = document.getElementById('engineInstallBtn');
  if (btn) btn.disabled = true;
  try {
    const res = await apiJson('/api/engine/install', {
      method: 'POST',
      body: JSON.stringify({
        version: engineStatus.latest_version || '',
        variant: hw.recommended_variant || '',
      }),
    });
    if (res && res.install) engineStatus.install = res.install;
    renderEngineModal();
    ensureEnginePolling();
    toast(engineTr('已开始下载 Tela 引擎'));
  } catch (e) {
    toast(engineTr('启动引擎安装失败：') + ((e && e.message) || ''));
    renderEngineModal();
  }
}

async function openEngineModalFromAbout() {
  const st = await fetchEngineStatus(true);
  if (st) {
    renderUpdateModal();
    // engineModal precedes updateModal in the DOM; close About first so it cannot cover the engine modal.
    closeModal('updateModal');
    openEngineModal();
  } else {
    toast(engineTr('检测 Tela 引擎失败，请检查网络或稍后重试'));
  }
}

function syncUpdateMetaFromStatus() {
  if (document.getElementById('updateModal')?.classList.contains('open')) renderUpdateModal();
}

function renderUpdateModal() {
  const localMeta = appStatus?.update || {};
  // Requirement B: About dialog must show the full version including build tag.
  const curVer = appStatus?.build_version || appStatus?.version || localMeta.current_version || 'v…';
  const versionText = verLabel(curVer, '…');
  // About card shares the exact same version source; a local failure must not break modal.
  try {
    const aboutVer = document.getElementById('updAboutVer');
    if (aboutVer) aboutVer.textContent = versionText;
  } catch (err) { console.error('renderAboutInfo failed:', err); }

  // Best Compatible Tela Engine Card
  const rawTc = localMeta.tela_compat || {};
  // Older backend wrote tela_compat as a plain string "ok"; normalize defensively
  // so the card never stays stuck on the checking placeholder.
  const tc = (typeof rawTc === 'string') ? {} : rawTc;
  const es = (engineStatus && typeof engineStatus === 'object') ? engineStatus : null;
  const hw = (es && es.hardware) || {};
  const telaCard = document.getElementById('updTelaCard');
  const telaBadge = document.getElementById('updTelaBadge');
  if (telaCard) telaCard.className = 'upd-card';
  const stMap = {
    optimal: { cls: 'ok', bcls: 'b-green', lbl: '最佳兼容' },
    compatible_upgradable: { cls: 'info', bcls: 'b-blue', lbl: '已兼容 · 可选升级' },
    upgrade_required: { cls: 'warn', bcls: 'b-amber', lbl: '建议升级引擎' },
    missing: { cls: 'err', bcls: 'b-red', lbl: '未检测到引擎' },
    unknown: { cls: 'warn', bcls: 'b-amber', lbl: '版本未知' },
  };
  const m = stMap[tc.status] || { cls: '', bcls: '', lbl: '状态未知' };
  if (telaCard && m.cls) telaCard.classList.add(m.cls);
  if (telaBadge) {
    telaBadge.className = 'badge ' + m.bcls;
    telaBadge.textContent = engineTr(m.lbl);
  }
  const setText = (id, text) => { const el = document.getElementById(id); if (el) el.textContent = text; };
  const telaExists = tc.tela_exists != null ? tc.tela_exists : (es ? es.exists : false);
  const localVer = tc.local_version || (es && es.local_version) || '';
  const latestVer = (es && es.latest_version) || tc.best_version || localMeta.current_version || '0.6.4';
  setText('updTelaLocal', telaExists ? (localVer ? 'v' + localVer : engineTr('未知')) : engineTr('未安装'));
  setText('updTelaBest', 'v' + latestVer);
  setText('updTelaMin', 'v' + (tc.min_version || '0.5.1'));
  setText('updTelaSummary', engineTr((es && es.summary) || tc.summary || '版本未知 · 请重试'));
  const tLink = document.getElementById('updTelaLink');
  if (tLink) tLink.href = tc.releases_url || (es && es.releases_url) || 'https://github.com/sfumato-ai/tela/releases';
  const hwEl = document.getElementById('updTelaHw');
  if (hwEl) {
    const parts = [];
    if (hw.has_gpu) {
      if (hw.gpu_name) parts.push(hw.gpu_name);
      if (hw.gpu_cc) parts.push('sm_' + hw.gpu_cc);
      if (hw.recommended_variant) parts.push(engineTr('推荐') + ' ' + hw.recommended_variant);
      if (hw.warning) parts.push(engineTr(hw.warning));
    } else if (hw.warning) {
      parts.push(engineTr(hw.warning));
    } else if (es && es.asset && es.asset.variant) {
      parts.push(engineTr('推荐') + ' ' + es.asset.variant);
    }
    hwEl.textContent = parts.join(' · ');
  }
  const updBtn = document.getElementById('updTelaUpdateBtn');
  if (updBtn) {
    const unsupported = hw.auto_download_supported === false;
    updBtn.disabled = false;
    if (unsupported) updBtn.textContent = engineTr('查看引擎安装选项');
    else if (es && es.status === 'update_available') updBtn.textContent = engineTr('下载并更新引擎');
    else if (es && es.status === 'missing') updBtn.textContent = engineTr('自动下载并安装引擎');
    else if (es && es.status === 'unknown') updBtn.textContent = engineTr('重新下载并安装引擎');
    else updBtn.textContent = engineTr('自动下载 / 更新引擎');
  }
  try { renderAppUpdateCard(); } catch (err) { console.error('renderAppUpdateCard failed:', err); }
}

/* ================= APP SELF-UPDATE (GITHUB RELEASES + CNB FALLBACK) ================= */
let appUpdateStatus = null;
let appUpdatePollTimer = null;
let _appUpdateCheckPromise = null;

function appUpdateTr(s) {
  try { return (window.I18n && typeof window.I18n.text === 'function') ? window.I18n.text(s) : s; }
  catch { return s; }
}

function _setAppUpdateStatus(st) {
  if (!st || typeof st !== 'object') return null;
  appUpdateStatus = st;
  if (st.download && st.download.active) ensureAppUpdatePolling();
  return st;
}

async function fetchAppUpdateStatus() {
  try {
    const st = await apiJson('/api/app-update/status');
    const ok = _setAppUpdateStatus(st);
    if (document.getElementById('updateModal')?.classList.contains('open')) renderAppUpdateCard();
    return ok;
  } catch (e) {
    console.warn('[app-update] status failed:', e && e.message ? e.message : e);
    return null;
  }
}

async function checkAppUpdate(force = true, opts = {}) {
  if (_appUpdateCheckPromise) return _appUpdateCheckPromise;
  if (appUpdateStatus?.download?.active) {
    if (document.getElementById('updateModal')?.classList.contains('open')) renderAppUpdateCard();
    return appUpdateStatus;
  }
  _appUpdateCheckPromise = (async () => {
    if (opts.render !== false && document.getElementById('updateModal')?.classList.contains('open')) renderAppUpdateCard();
    try {
      const st = await apiJson('/api/app-update/check', {
        method: 'POST',
        body: JSON.stringify({ force: !!force }),
      });
      const ok = _setAppUpdateStatus(st);
      if (opts.notify) {
        if (ok && ok.error) toast(appUpdateTr('应用更新检查失败，请检查网络或稍后重试'));
        else toast(appUpdateTr('已重新检查应用更新'));
      }
      return ok;
    } catch (e) {
      console.warn('[app-update] check failed:', e && e.message ? e.message : e);
      if (opts.notify) toast(appUpdateTr('应用更新检查失败，请检查网络或稍后重试'));
      return null;
    } finally {
      _appUpdateCheckPromise = null;
      if (document.getElementById('updateModal')?.classList.contains('open')) renderAppUpdateCard();
    }
  })();
  return _appUpdateCheckPromise;
}

async function refreshAppUpdateCheck() {
  return checkAppUpdate(true, { notify: true });
}

async function checkAppUpdateOnStartup() {
  try {
    const st = await checkAppUpdate(false, { render: false });
    if (st && st.update_available && st.latest_tag && window.__appUpdateNotifiedTag !== st.latest_tag) {
      window.__appUpdateNotifiedTag = st.latest_tag;
      toast(appUpdateTr('发现新版本，可在「关于」中更新'));
    }
    if (st && st.download && st.download.active) ensureAppUpdatePolling();
  } catch {}
}

function ensureAppUpdatePolling() {
  if (appUpdatePollTimer) return;
  let prevReady = false;
  appUpdatePollTimer = setInterval(async () => {
    const st = await fetchAppUpdateStatus();
    if (!st) return;
    const d = st.download || {};
    if (d.active) return;
    if (appUpdatePollTimer) { clearInterval(appUpdatePollTimer); appUpdatePollTimer = null; }
    if (d.ready && !prevReady) {
      toast(appUpdateTr('应用更新下载完成并通过校验，点击「重启并更新」完成安装'));
    } else if (d.error) {
      toast(appUpdateTr('应用更新下载失败：') + d.error);
    }
    if (document.getElementById('updateModal')?.classList.contains('open')) renderAppUpdateCard();
  }, 500);
}

async function startAppUpdateDownload() {
  try {
    const st = await apiJson('/api/app-update/download', {
      method: 'POST',
      body: JSON.stringify({}),
    });
    _setAppUpdateStatus(st);
    if (st && st.download && st.download.active) {
      ensureAppUpdatePolling();
      toast(appUpdateTr('已开始下载应用更新'));
    } else if (st && !st.update_available && st.checked) {
      toast(appUpdateTr('当前已是最新版本。'));
    }
    if (document.getElementById('updateModal')?.classList.contains('open')) renderAppUpdateCard();
  } catch (e) {
    toast(appUpdateTr('启动应用更新失败：') + ((e && e.message) || ''));
    if (document.getElementById('updateModal')?.classList.contains('open')) renderAppUpdateCard();
  }
}

async function applyAppUpdate() {
  try {
    const res = await apiJson('/api/app-update/apply', {
      method: 'POST',
      body: JSON.stringify({}),
    });
    if (res && res.applying) {
      toast(appUpdateTr('正在重启以完成更新…'));
      const btn = document.getElementById('updAppInstallBtn');
      if (btn) btn.disabled = true;
      const checkBtn = document.getElementById('updAppCheckBtn');
      if (checkBtn) checkBtn.disabled = true;
      const summary = document.getElementById('updAppSummary');
      if (summary) summary.textContent = appUpdateTr('正在重启以完成更新…');
    }
  } catch (e) {
    toast(appUpdateTr('启动应用更新失败：') + ((e && e.message) || ''));
  }
}

async function onAppUpdatePrimary() {
  const d = (appUpdateStatus && appUpdateStatus.download) || {};
  if (d.ready) return applyAppUpdate();
  if (d.active) return;
  if (appUpdateStatus && appUpdateStatus.update_available) return startAppUpdateDownload();
  return checkAppUpdate(true, { notify: true });
}

function renderAppUpdateCard() {
  const card = document.getElementById('updAppCard');
  if (!card) return;
  const st = appUpdateStatus || {};
  const d = st.download || {};
  const checking = !!_appUpdateCheckPromise;
  const setText = (id, text) => { const el = document.getElementById(id); if (el) el.textContent = text; };
  const curVer = st.current_version || appStatus?.build_version || appStatus?.version || 'v…';
  setText('updAppLocal', st.checked || st.current_version ? verLabel(curVer, '…') : '--');
  setText('updAppLatest', st.latest_version ? verLabel(st.latest_version, '--') : '--');
  const sourceEl = document.getElementById('updAppSource');
  if (sourceEl) {
    const source = st.source || d.source || '';
    if (source === 'cnb') {
      sourceEl.textContent = appUpdateTr('更新源：CNB（GitHub 备用源）');
      sourceEl.style.display = '';
    } else if (source === 'github') {
      sourceEl.textContent = appUpdateTr('更新源：GitHub');
      sourceEl.style.display = '';
    } else {
      sourceEl.textContent = '';
      sourceEl.style.display = 'none';
    }
  }
  const link = document.getElementById('updAppLink');
  if (link) link.href = st.releases_url || 'https://github.com/MagicCheshireMeow/TelaStudio/releases';

  let badgeText = '尚未检查';
  let bClass = '';
  let cardClass = 'upd-card';
  if (d.active) {
    badgeText = '正在下载';
    bClass = 'b-blue';
    cardClass += ' info';
  } else if (d.ready) {
    badgeText = '等待重启';
    bClass = 'b-amber';
    cardClass += ' warn';
  } else if (checking && !st.checked) {
    badgeText = '检测中';
    bClass = 'b-blue';
  } else if (st.update_available) {
    badgeText = '发现更新';
    bClass = 'b-amber';
    cardClass += ' warn';
  } else if (st.checked && st.remote_checked) {
    badgeText = '已是最新';
    bClass = 'b-green';
    cardClass += ' ok';
  } else if (checking) {
    badgeText = '检测中';
    bClass = 'b-blue';
  } else if (st.error) {
    badgeText = '检测失败';
    bClass = 'b-red';
    cardClass += ' err';
  }
  card.className = cardClass;
  const badge = document.getElementById('updAppBadge');
  if (badge) {
    badge.className = 'badge ' + bClass;
    badge.textContent = appUpdateTr(badgeText);
  }

  let summary = '尚未检查更新。';
  if (d.active) summary = '正在下载更新…';
  else if (d.ready) summary = '更新已下载并校验完成，点击重启并更新。';
  else if (d.error) summary = '应用更新下载失败，请重试。';
  else if (checking) summary = '正在检查最新版本…';
  else if (st.update_available) summary = '发现新版本，下载完成后会自动校验并替换当前程序。';
  else if (st.checked && st.remote_checked) summary = '当前已是最新版本。';
  else if (st.error) summary = '检查更新失败，请检查网络或稍后重试。';
  setText('updAppSummary', appUpdateTr(summary));

  const errEl = document.getElementById('updAppError');
  const errText = !d.active && !d.ready ? (d.error || st.error || '') : '';
  if (errEl) {
    errEl.textContent = errText;
    errEl.style.display = errText ? '' : 'none';
  }

  const wrap = document.getElementById('updAppProgressWrap');
  const bar = document.getElementById('updAppProgressBar');
  const ptxt = document.getElementById('updAppProgressText');
  const showProgress = !!(d.active || d.ready || (d.phase && d.phase !== 'idle' && d.phase !== ''));
  if (wrap) wrap.classList.toggle('hidden', !showProgress);
  if (showProgress) {
    const pct = d.ready ? 100 : Math.max(0, Math.min(100, Number(d.percent) || 0));
    if (bar) bar.style.width = pct + '%';
    if (ptxt) {
      if (d.active) ptxt.textContent = appUpdateTr('正在下载更新…') + ' ' + pct + '%';
      else if (d.ready) ptxt.textContent = appUpdateTr('下载完成，已通过 SHA-256 校验');
      else if (d.error) ptxt.textContent = d.error;
      else ptxt.textContent = appUpdateTr('等待开始…');
    }
  }

  const checkBtn = document.getElementById('updAppCheckBtn');
  if (checkBtn) {
    checkBtn.disabled = checking || !!d.active;
    checkBtn.textContent = checking ? appUpdateTr('正在检查…') : appUpdateTr('检查更新');
  }
  const installBtn = document.getElementById('updAppInstallBtn');
  if (installBtn) {
    const canInstall = !!d.ready || (!!st.update_available && !d.active && !checking);
    installBtn.disabled = !canInstall;
    if (d.active) installBtn.textContent = appUpdateTr('正在下载更新…');
    else if (d.ready) installBtn.textContent = appUpdateTr('重启并更新');
    else installBtn.textContent = appUpdateTr('下载并安装更新');
  }
}

/* ================= INIT ================= */
(function () {
  let initPromise = null;
  const listeners = Object.create(null);
  window.TelaApp = {
    init() {
      if (initPromise) return initPromise;
      initPromise = (async () => {
  syncThemeControls();
  // Skin + sticky offsets are dictionary-independent: apply before I18n.ready so first paint matches.
  initUiSkin();
  syncLayoutStickyOffsets();
  // Titlebar wiring is non-blocking and degrades to no-op outside Tauri.
  bindTitlebarInteractions();
  bindCloseRequestListener();
  void syncMaximizeIcon();
  syncI18nAttrs();
  try { window.I18n?.onChange?.(syncI18nAttrs); } catch {}
  try { window.I18n?.onChange?.(() => emitAppEvent('language-change', { language: (window.I18n && window.I18n.language) || '' })); } catch {}
  try {
    window.matchMedia?.('(prefers-color-scheme: dark)').addEventListener('change', () => {
      if (getThemePref() === 'auto') syncThemeControls('auto');
    });
  } catch {}
  // First paint: mount the right stage template before awaiting heavy backend probes
  // (/api/status runs tela doctor / CLI help / GPU probes); default beginner/video
  // matches the shell initial state and setMode/setTask refresh it in place after status returns.
  try { mountStage(); } catch {}
  await I18n.ready;
  syncI18nAttrs();
  initRailCollapse();
  initHwDock();
  initLayoutStickyObserver();
  bindTermScrollListener();
  syncVidField('aspect', '16:9');
  syncImgField('aspect', '9:16');
  syncSwapField('aspect', 'auto');
  syncUpscaleField('upscaler', state.upscale.upscaler);
  ['bVidPrompt', 'pVidPrompt', 'bSwapEditPrompt', 'pSwapCustomPrompt', 'bSwapSceneNote', 'pSwapSceneNote', 'bImgPrompt', 'pImgPrompt', 'promptExpandArea'].forEach(id => {
    bindRefAutocomplete(document.getElementById(id));
  });
  try { initDialogueAssist(); } catch {}
  try { initUpscaleCompareBindings(); } catch {}
  try { initLightboxInteractions(); } catch {}
  bindDropZones();
  setShotsMode('frames', { silent: true });
  await Promise.all([loadStatus(), loadRecipes(), loadPromptBank(), loadGallery()]);
  // v0.5.26：异步检测 Tela 引擎（不阻塞首屏）；缺失/可更新时弹出引擎安装/更新弹窗。
  void checkEngineOnStartup();
  // Check app self-update silently on startup (non-blocking; never auto-downloads or installs).
  void checkAppUpdateOnStartup();
  // 启动时在线模型清单拉取是异步的：首屏若仍为 pending/refreshing，轮询至完成并重载状态。
  void watchModelCatalogRefresh();
  syncLayoutStickyOffsets();
  startHwWatch();
  // BASE-07：启动恢复工作区参数；beforeunload 立即写。
  try { restoreWorkspacePrefs(); } catch {}
  try {
    const savedOutDir = localStorage.getItem('tela.ui.outDir') || '';
    ['swap', 'video', 'image', 'upscale'].forEach(k => { if (state[k]) state[k].outDir = savedOutDir; });
    syncBatchUiFromState();
  } catch {}
  try { loadWorkbenchAssetRefs(); } catch {}
  try { restoreShotsRefsFromPrefs(); } catch {}
  window.addEventListener('beforeunload', () => { try { saveWorkspacePrefs(); } catch {} });
  // BASE-08：为 6 个主输入框动态挂「⤢ 放大」按钮（稳健失败，不阻断首屏）。
  try { installPromptExpandButtons(); } catch {}
  // BASE-09：故事板全局参考图 chip 初始化。
  try { renderShotsRefs(); } catch {}
  // BASE-07：控件变更 120ms 防抖写工作区参数。
  bindWorkspacePrefListeners();      })();
      return initPromise;
    },
    on(event, fn) {
      if (typeof fn !== 'function') return () => {};
      (listeners[event] || (listeners[event] = [])).push(fn);
      return () => {
        const arr = listeners[event];
        const i = arr ? arr.indexOf(fn) : -1;
        if (i >= 0) arr.splice(i, 1);
      };
    },
    emit(event, payload) {
      const arr = listeners[event];
      if (!arr) return;
      for (const fn of arr.slice()) { try { fn(payload); } catch {} }
    },
    get state() { return state; },
    getState() { return state; },
    getTask() { return task; },
    getMode() { return mode; },
    // T5: called by core/shell-runtime.js after a shell swap. Null-safe so minimal/test shells that do
    // not contain every product control still switch cleanly; must not start timers/SSE/listeners.
    syncAfterShellMount(ctx) {
      try { syncThemeControls(); } catch {}
      try { syncSkinControls(getUiSkin()); } catch {}
      try { bindUiSkinKeyboard(); } catch {}
      try { syncI18nAttrs(); } catch {}
      // T5: repopulate language options (external locale list cached from loadStatus) on new DOM.
      try { if (window.I18n && typeof I18n.setAvailableLanguages === 'function') I18n.setAvailableLanguages(availableLanguagesCache); } catch {}
      try {
        ['swap', 'video', 'image', 'upscale'].forEach(k => {
          document.getElementById('tab-' + k)?.classList.toggle('active', k === task);
          document.getElementById('b-' + k)?.classList.toggle('hidden', k !== task);
          document.getElementById('p-' + k)?.classList.toggle('hidden', k !== task);
        });
        const ctas = { swap: engineTr(getSwapCtaLabel()), video: engineTr('开始生成有声视频'), image: engineTr('生成超清大图'), upscale: engineTr('开始原生高清超分') };
        const bc = document.getElementById('bCta'); if (bc) bc.textContent = ctas[task] || engineTr('开始生成');
        const pc = document.getElementById('pCta'); if (pc) pc.textContent = ctas[task] || engineTr('开始生成');
        document.getElementById('btn-beg')?.classList.toggle('active', mode === 'beginner');
        document.getElementById('btn-pro')?.classList.toggle('active', mode === 'pro');
        document.getElementById('beginnerView')?.classList.toggle('hidden', mode !== 'beginner');
        document.getElementById('proView')?.classList.toggle('hidden', mode !== 'pro');
      } catch {}
      // T5: re-apply persisted rail collapse (intermediate shells may omit #navRail) + element-level binders
      // to the newly mounted DOM. All binders are idempotent (_xxxBound guards) so reactivation is safe.
      try { initRailCollapse(); } catch {}
      try { bindTitlebarInteractions(); } catch {}
      try { bindTermScrollListener(); } catch {}
      try {
        ['bVidPrompt', 'pVidPrompt', 'bSwapEditPrompt', 'pSwapCustomPrompt', 'bSwapSceneNote', 'pSwapSceneNote', 'bImgPrompt', 'pImgPrompt', 'promptExpandArea']
          .forEach(id => bindRefAutocomplete(document.getElementById(id)));
      } catch {}
      try { initDialogueAssist(); } catch {}
      try { initUpscaleCompareBindings(); } catch {}
      try { initLightboxInteractions(); } catch {}
      try { bindDropZones(); } catch {}
      try { installPromptExpandButtons(); } catch {}
      try { bindWorkspacePrefListeners(); } catch {}
      // T5: re-render core-owned read-only/dynamic areas from appStatus/state.
      try {
        if (appStatus) {
          const vt = document.getElementById('verTag');
          if (vt) vt.textContent = verLabel(appStatus.version, '0.4.15');
        }
      } catch {}
      try { if (appStatus) renderTopHardware(); } catch {}
      try { if (modelReadiness) renderModelReadiness(modelReadiness); } catch {}
      try { updateStepSummaries(); } catch {}
      try { setSwapEngine(state.swap.engine || 'ref2va', { preserveMp: true, preserveCkpt: true, silent: true }); } catch {}
      try { renderShotsRefs(); } catch {}
      // T5: redraw open modal / drawer dynamic content (classes/open state were restored by runtime).
      try { if (document.getElementById('modelsModal')?.classList.contains('open')) renderModelManager(); } catch {}
      try { if (document.getElementById('settingsModal')?.classList.contains('open')) syncSettingsModalAfterShellMount(); } catch {}
      try { if (document.getElementById('updateModal')?.classList.contains('open')) renderUpdateModal(); } catch {}
      try { if (document.getElementById('engineModal')?.classList.contains('open')) renderEngineModal(); } catch {}
      try { if (document.getElementById('taskDrawerModal')?.classList.contains('open')) syncTaskDrawerAfterShellMount(); } catch {}
      try { if (typeof syncRailWidthForSkin === 'function') syncRailWidthForSkin(); } catch {}
      try { initLayoutStickyObserver(); } catch {}
      try { if (typeof syncLayoutStickyOffsets === 'function') syncLayoutStickyOffsets(); } catch {}
    },
    get initialized() { return !!initPromise; },
  };
})();

// BASE-08：在 6 个提示词输入框后插入「放大编辑」工具条（双击空白处也可打开；幂等；DOM 缺失静默跳过）。
function installPromptExpandButtons() {
  const ids = ['bVidPrompt','pVidPrompt','bSwapEditPrompt','pSwapCustomPrompt','bImgPrompt','pImgPrompt'];
  for (const id of ids) {
    const ta = document.getElementById?.(id);
    if (!ta || ta._expandBtnAttached) continue;
    ta._expandBtnAttached = true;
    try { ta.classList?.add('prompt-input'); } catch {}
    const wrap = ta.closest ? ta.closest('.prompt-hl-wrap') : null;
    const anchor = wrap || ta;
    if (!anchor || !anchor.parentNode) continue;
    const bar = document.createElement?.('div');
    if (!bar) continue;
    bar.className = 'prompt-edit-foot';
    const hint = document.createElement('span');
    hint.className = 'prompt-edit-hint';
    hint.setAttribute('data-i18n-key', '双击输入框空白处可放大编辑');
    hint.textContent = '双击输入框空白处可放大编辑';
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'btn btn-sm prompt-expand-btn';
    btn.textContent = '⤢ 放大编辑';
    btn.setAttribute('data-i18n-key', '⤢ 放大编辑');
    btn.title = '放大编写提示词';
    btn.onclick = () => openPromptExpand(id);
    bar.appendChild(hint);
    bar.appendChild(btn);
    try { anchor.parentNode.insertBefore(bar, anchor.nextSibling); } catch {}
  }
}

/* ===== BASE-06 / BASE-07 / BASE-08 / BASE-09 / BASE-03：v0.4.15 UI 增量（逐点 cherry-pick，保留 Tauri 适配） ===== */

// BASE-07 工作区参数记忆：4 类任务控件值持久化到 localStorage（主存储），不存临时上传路径。
const WORKSPACE_PREFS_KEY = 'tela.ui.workspace_prefs.v1';
const WORKSPACE_CONTROL_IDS = [
  'bVidPrompt', 'pVidPrompt', 'bSwapEditPrompt', 'pSwapCustomPrompt', 'bImgPrompt', 'pImgPrompt',
  'bVidAspect', 'pVidAspect', 'bImgAspect', 'pImgAspect', 'cfgVramBudgetMode', 'cfgVramPolicy',
  'cfgTextQuant', 'cfgGpuLimit', 'bBatchCount', 'pBatchCount'
];
// T5: idempotent per-element binding so newly mounted shell DOM re-binds workspace save listeners.
function bindWorkspacePrefListeners() {
  for (const id of WORKSPACE_CONTROL_IDS) {
    const el = document.getElementById?.(id);
    if (!el || el._wsPrefBound) continue;
    el._wsPrefBound = true;
    el.addEventListener?.('input', scheduleWorkspacePrefsSave);
    el.addEventListener?.('change', scheduleWorkspacePrefsSave);
  }
}
let _workspacePrefsTimer = null;
function captureWorkspacePrefs() {
  const prefs = {};
  for (const id of WORKSPACE_CONTROL_IDS) {
    const el = document.getElementById?.(id);
    if (!el) continue;
    // 不持久化临时上传文件路径与文件输入。
    if (el.type === 'file') continue;
    prefs[id] = { value: el.value, checked: !!el.checked };
  }
  return prefs;
}
function _workspacePrefSyncTarget(id) {
  if (id === 'bVidPrompt' || id === 'pVidPrompt') return { key: 'vidPrompt', apply: v => syncVidField('prompt', v) };
  if (id === 'bVidAspect' || id === 'pVidAspect') return { key: 'vidAspect', apply: v => syncVidField('aspect', v) };
  if (id === 'bImgPrompt' || id === 'pImgPrompt') return { key: 'imgPrompt', apply: v => syncImgField('prompt', v) };
  if (id === 'bImgAspect' || id === 'pImgAspect') return { key: 'imgAspect', apply: v => syncImgField('aspect', v) };
  if (id === 'bSwapSceneNote' || id === 'pSwapSceneNote') return { key: 'swapSceneNote', apply: v => syncSwapField('sceneNote', v) };
  if (id === 'bSwapEditPrompt' || id === 'pSwapCustomPrompt') return { key: 'swapCustomPrompt', apply: v => syncSwapField('customPrompt', v) };
  if (id === 'bBatchCount' || id === 'pBatchCount') return { key: 'batchCount', apply: v => syncBatchField('count', v) };
  return null;
}
function restoreWorkspacePrefs() {
  let prefs = null;
  try { prefs = JSON.parse(localStorage.getItem(WORKSPACE_PREFS_KEY) || 'null'); } catch {}
  if (!prefs || typeof prefs !== 'object') return;
  const restoredSync = new Set();
  for (const [id, v] of Object.entries(prefs)) {
    const el = document.getElementById?.(id);
    if (!el || !v) continue;
    try {
      const syncTarget = _workspacePrefSyncTarget(id);
      if (syncTarget) {
        if (restoredSync.has(syncTarget.key) || v.value === undefined) continue;
        const val = String(v.value);
        const isSelect = String(el.tagName || '').toUpperCase() === 'SELECT';
        if (isSelect && el.options && ![...el.options].some(o => o.value === val)) continue;
        restoredSync.add(syncTarget.key);
        syncTarget.apply(val);
        continue;
      }
      if (v.value !== undefined) {
        const val = String(v.value);
        const isSelect = String(el.tagName || '').toUpperCase() === 'SELECT';
        if (isSelect && el.options && ![...el.options].some(o => o.value === val)) continue;
        el.value = val;
      }
      if (v.checked !== undefined) el.checked = !!v.checked;
    } catch {}
  }
}
function saveWorkspacePrefs() {
  try { localStorage.setItem(WORKSPACE_PREFS_KEY, JSON.stringify(captureWorkspacePrefs())); } catch {}
}
function scheduleWorkspacePrefsSave() {
  if (_workspacePrefsTimer) clearTimeout(_workspacePrefsTimer);
  _workspacePrefsTimer = setTimeout(() => { _workspacePrefsTimer = null; saveWorkspacePrefs(); }, 120);
}
function resetWorkspacePrefs() {
  try { localStorage.removeItem(WORKSPACE_PREFS_KEY); } catch {}
  toast(I18n.text('已恢复默认工作区参数'));
}

// BASE-06 设置关闭时自动保存：开窗取快照，关闭时脏检查后自动保存（可放弃更改）。
let _settingsSnapshot = null;
function _captureSettingsSnapshot() {
  try { _settingsSnapshot = JSON.stringify(captureWorkspacePrefs()); } catch { _settingsSnapshot = null; }
}
async function closeModalSettingsAutoSave(discard) {
  if (discard) { _settingsSnapshot = null; closeModal('settingsModal'); return; }
  let dirty = false;
  try { dirty = JSON.stringify(captureWorkspacePrefs()) !== _settingsSnapshot; } catch {}
  if (dirty && appStatus?.config?.auto_save !== false) {
    try { await saveSettings(); } catch {}
  }
  _settingsSnapshot = null;
  closeModal('settingsModal');
}

// BASE-08 提示词放大编辑器：6 个主输入框 + 分镜 textarea 的双向同步放大编辑。
// 支持传入元素（分镜 textarea 无 id）或元素 id；标题按来源字段显示。
function _promptExpandTitleText(src) {
  const id = (src && src.id) || '';
  const isShot = !!(src && src.classList && src.classList.contains('shot-prompt-ta'));
  const map = {
    bVidPrompt: '视频画面与声音', pVidPrompt: '视频画面与声音',
    bSwapEditPrompt: '换人 / 编辑描述', pSwapCustomPrompt: '换人 / 编辑描述', pSwapEditPrompt: '换人 / 编辑描述',
    bSwapSceneNote: '场景与动作指导', pSwapSceneNote: '场景与动作指导',
    bImgPrompt: '生图画面描述', pImgPrompt: '生图画面描述',
  };
  return I18n.text(isShot ? '分镜画面描述' : (map[id] || '提示词编辑'));
}
function openPromptExpand(sourceId) {
  const src = (sourceId && typeof sourceId === 'object' && sourceId.nodeType === 1)
    ? sourceId
    : document.getElementById?.(sourceId);
  const modal = document.getElementById('promptExpandModal');
  const area = document.getElementById('promptExpandArea');
  if (!src || !modal || !area) return;
  hideRefPop();
  area.value = src.value || '';
  area._sourceEl = src;
  area.dataset.sourceId = src.id || '';
  if (src.dataset && src.dataset.shotIdx != null && src.dataset.shotIdx !== '') area.dataset.shotIdx = String(src.dataset.shotIdx);
  else delete area.dataset.shotIdx;
  const titleEl = document.getElementById('promptExpandTitle');
  if (titleEl) titleEl.textContent = _promptExpandTitleText(src);
  if (typeof bindRefAutocomplete === 'function') bindRefAutocomplete(area);
  modal.classList.add('open');
  emitAppEvent('modal-open', { id: 'promptExpandModal' });
  onPromptExpandInput();
  try {
    area.focus();
    if (typeof area.setSelectionRange === 'function') area.setSelectionRange(area.value.length, area.value.length);
    area.scrollTop = 0;
  } catch {}
}
function onPromptExpandInput() {
  const area = document.getElementById('promptExpandArea');
  const src = (area && area._sourceEl && area._sourceEl.nodeType === 1)
    ? area._sourceEl
    : document.getElementById?.(area?.dataset?.sourceId);
  if (area && src) { src.value = area.value; src.dispatchEvent?.(new Event('input', { bubbles: true })); }
  const counter = document.getElementById('promptExpandCount');
  if (counter && area) counter.textContent = `${area.value.length} 字 · ${(area.value.split('||').length - 1)} 段`;
  if (typeof updateDialogueUi === 'function') updateDialogueUi();
}
function commitPromptExpand() {
  onPromptExpandInput();
  closeModal('promptExpandModal');
}
// 双击提示词输入框空白区域弹出放大编辑对话框：仅当双击没有选中文字（选区折叠）时触发，
// 保留双击选词的原生行为；覆盖 6 个主输入框、场景指导单行框与分镜 textarea。
const PROMPT_EDITOR_DBLCLICK_IDS = ['bVidPrompt', 'pVidPrompt', 'bSwapEditPrompt', 'pSwapCustomPrompt', 'pSwapEditPrompt', 'bSwapSceneNote', 'pSwapSceneNote', 'bImgPrompt', 'pImgPrompt'];
function shouldOpenPromptEditorOnDblClick(ta) {
  if (!ta) return false;
  try {
    if (typeof ta.selectionStart === 'number' && typeof ta.selectionEnd === 'number') {
      if (ta.selectionStart !== ta.selectionEnd) return false;
    }
  } catch {}
  return true;
}
function handlePromptEditorDblClick(e) {
  const t = e && e.target;
  if (!t || !t.tagName) return;
  const isShotTa = t.tagName === 'TEXTAREA' && t.classList && t.classList.contains('shot-prompt-ta');
  const isNamed = (t.tagName === 'TEXTAREA' || t.tagName === 'INPUT') && PROMPT_EDITOR_DBLCLICK_IDS.indexOf(t.id) >= 0;
  if (!isShotTa && !isNamed) return;
  if (!shouldOpenPromptEditorOnDblClick(t)) return;
  if (e.preventDefault) e.preventDefault();
  openPromptExpand(t);
}
document.addEventListener?.('dblclick', handlePromptEditorDblClick);
// BASE-08：放大框内 Ctrl/Cmd+Enter 确认、Esc 关闭（全局键盘兜底）。
document.addEventListener?.('keydown', (e) => {
  const modal = document.getElementById?.('promptExpandModal');
  if (!modal || !modal.classList?.contains('open')) return;
  if (e.key === 'Escape') { closeModal('promptExpandModal'); }
  else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault?.(); commitPromptExpand(); }
});

// BASE-09 Storyboard 全局参考图：≤9 张，chip 可移除；编译期 --ref 由 argv.rs 处理。
// Workbench asset center: persisted global refs + reusable reference library (character/scene/prop/other).
const WORKBENCH_ASSET_REFS_KEY = 'tela.ui.workbench_asset_refs.v1';
const WORKBENCH_SHOTS_REFS_KEY = 'tela.ui.workbench_shots_refs.v1';
const WORKBENCH_ASSET_REFS_MAX = 200;
const WORKBENCH_ASSET_REF_CATEGORIES = ['character', 'scene', 'prop', 'other'];
const WORKBENCH_ASSET_REF_MEDIA_TYPES = ['image', 'video', 'audio', 'file'];
let shotsRefs = [];
let workbenchAssetRefs = [];
let workbenchAssetRefSeq = 0;
let assetPickState = null;

function _assetRefMediaType(raw) {
  const r = raw && typeof raw === 'object' ? raw : {};
  let mt = String(r.media_type || r.mediaType || r.type || '').trim().toLowerCase();
  if (mt.startsWith('video/')) mt = 'video';
  else if (mt.startsWith('audio/')) mt = 'audio';
  else if (mt.startsWith('image/')) mt = 'image';
  if (WORKBENCH_ASSET_REF_MEDIA_TYPES.includes(mt)) return mt;
  const ext = String(r.name || r.path || r.url || '').split(/[?#]/)[0].toLowerCase().match(/\.([a-z0-9]{2,5})$/);
  const e = ext ? ext[1] : '';
  if (['mp4', 'mov', 'mkv', 'webm', 'avi', 'm4v'].includes(e)) return 'video';
  if (['mp3', 'wav', 'm4a', 'flac', 'ogg'].includes(e)) return 'audio';
  if (e === 'safetensors' || /\.safetensors$/i.test(String(r.name || r.path || r.url || '').split(/[?#]/)[0])) return 'file';
  return 'image';
}

function _assetRefCompactMeta(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const out = {};
  ['width', 'height', 'duration', 'fps', 'probed', 'suggested_aspect', 'media_type', 'has_audio'].forEach(k => {
    const v = raw[k];
    if (typeof v === 'number' && Number.isFinite(v)) out[k] = v;
    else if (typeof v === 'string' && v.trim()) out[k] = v.trim().slice(0, 48);
    else if (typeof v === 'boolean') out[k] = v;
  });
  return Object.keys(out).length ? out : null;
}

function _assetOutputRelFromPath(pathStr) {
  let s = String(pathStr || '').trim().replace(/\\/g, '/');
  if (!s) return '';
  s = s.replace(/^\/\/\?\/+/, '');
  let m = s.match(/(?:^|\/)outputs\/(uploads|videos|swaps|images|upscales)\/(.+)$/i);
  if (m) return m[1].toLowerCase() + '/' + m[2].replace(/^\/+|\/+$/g, '');
  m = s.match(/(?:^|\/)(uploads|videos|swaps|images|upscales)\/(.+)$/i);
  if (m) return m[1].toLowerCase() + '/' + m[2].replace(/^\/+|\/+$/g, '');
  return '';
}

function _assetOutputUrlForRel(rel) {
  const clean = String(rel || '').trim().replace(/\\/g, '/').replace(/^\/+/, '');
  if (!clean) return '';
  const encoded = clean.split('/').map(encodeURIComponent).join('/');
  const ua = String((typeof navigator !== 'undefined' && (navigator.userAgent || navigator.platform)) || '');
  const base = /Windows|Android/i.test(ua) ? 'http://tela-output.localhost/' : 'tela-output://localhost/';
  return base + encoded;
}

function _assetUrlFromPath(pathStr) {
  return _assetOutputUrlForRel(_assetOutputRelFromPath(pathStr));
}

function _assetRefNorm(raw) {
  const r = raw && typeof raw === 'object' ? raw : {};
  const path = String(r.path || '').trim();
  let url = String(r.url || '').trim();
  if (!url && path) url = _assetUrlFromPath(path);
  if (!url && !path) return null;
  const cat = WORKBENCH_ASSET_REF_CATEGORIES.includes(String(r.category || '')) ? String(r.category) : 'other';
  const baseName = path ? String(path).split(/[\\/]/).pop() : '';
  const name = String(r.name || r.orig_name || baseName || 'reference').trim().slice(0, 120);
  return {
    id: String(r.id || ('ref-' + Date.now().toString(36) + '-' + (++workbenchAssetRefSeq))),
    name,
    category: cat,
    note: String(r.note || '').slice(0, 240),
    path,
    url,
    media_type: _assetRefMediaType(r),
    meta: _assetRefCompactMeta(r.meta),
    thumb_url: String(r.thumb_url || '').trim().slice(0, 1024),
    addedAt: Number(r.addedAt) || Date.now(),
  };
}
function loadWorkbenchAssetRefs() {
  try {
    const raw = JSON.parse(localStorage.getItem(WORKBENCH_ASSET_REFS_KEY) || '[]');
    const arr = Array.isArray(raw) ? raw : [];
    workbenchAssetRefs = arr.map(_assetRefNorm).filter(Boolean).slice(0, WORKBENCH_ASSET_REFS_MAX);
  } catch {
    workbenchAssetRefs = [];
  }
  return workbenchAssetRefs;
}
function saveWorkbenchAssetRefs() {
  try { localStorage.setItem(WORKBENCH_ASSET_REFS_KEY, JSON.stringify(workbenchAssetRefs.slice(0, WORKBENCH_ASSET_REFS_MAX))); } catch {}
}
function saveShotsRefsToPrefs() {
  try {
    localStorage.setItem(WORKBENCH_SHOTS_REFS_KEY, JSON.stringify((shotsRefs || []).slice(0, 9).map(r => ({
      path: r.path || '', url: r.url || '', name: r.name || '', media_type: r.media_type || 'image',
    }))));
  } catch {}
}
function restoreShotsRefsFromPrefs() {
  try {
    const raw = JSON.parse(localStorage.getItem(WORKBENCH_SHOTS_REFS_KEY) || '[]');
    if (Array.isArray(raw)) {
      shotsRefs = raw.filter(r => r && r.url).slice(0, 9).map(r => ({
        path: r.path || '', url: r.url || '', name: r.name || '', media_type: r.media_type || 'image',
      }));
    }
  } catch {}
}
function _assetRefInStoryboard(item) {
  const url = String((item && item.url) || '');
  const path = String((item && item.path) || '');
  return (shotsRefs || []).some(r => (url && r.url === url) || (path && r.path === path));
}
function _assetRefsCounts(list) {
  const arr = Array.isArray(list) ? list : workbenchAssetRefs;
  const counts = { all: arr.length, character: 0, scene: 0, prop: 0, other: 0, inStoryboard: 0, media: { image: 0, video: 0, audio: 0, file: 0 } };
  arr.forEach(it => {
    if (!it) return;
    const c = WORKBENCH_ASSET_REF_CATEGORIES.includes(it.category) ? it.category : 'other';
    counts[c]++;
    const mt = WORKBENCH_ASSET_REF_MEDIA_TYPES.includes(it.media_type) ? it.media_type : 'image';
    counts.media[mt]++;
    if (_assetRefInStoryboard(it)) counts.inStoryboard++;
  });
  return counts;
}
function getWorkbenchAssetRefsView(opts = {}) {
  const o = opts || {};
  const category = String(o.category || 'all').toLowerCase();
  const mediaRaw = String(o.media_type != null ? o.media_type : (o.type != null ? o.type : (o.media || 'all'))).toLowerCase();
  const media = WORKBENCH_ASSET_REF_MEDIA_TYPES.includes(mediaRaw) ? mediaRaw : 'all';
  const search = String(o.search != null ? o.search : (o.q != null ? o.q : (o.query || ''))).trim().toLowerCase();
  const all = Array.isArray(workbenchAssetRefs) ? workbenchAssetRefs : [];
  let items = all.slice();
  if (category && category !== 'all' && WORKBENCH_ASSET_REF_CATEGORIES.includes(category)) {
    items = items.filter(it => it.category === category);
  }
  if (media !== 'all') {
    items = items.filter(it => (WORKBENCH_ASSET_REF_MEDIA_TYPES.includes(it.media_type) ? it.media_type : 'image') === media);
  }
  if (search) {
    items = items.filter(it => [it.name, it.note, it.category, it.path].filter(Boolean).join(' ').toLowerCase().includes(search));
  }
  items.sort((a, b) => (Number(b.addedAt) || 0) - (Number(a.addedAt) || 0));
  items = items.map(it => Object.assign({}, it, { inStoryboard: _assetRefInStoryboard(it) }));
  return {
    items,
    total: items.length,
    counts: _assetRefsCounts(all),
    filter: { category: category || 'all', search, media_type: media },
  };
}
function _workbenchRefDupe(item) {
  return workbenchAssetRefs.find(x => (item.url && x.url === item.url) || (item.path && x.path === item.path));
}
function addWorkbenchAssetRefs(rawList) {
  const added = [];
  (Array.isArray(rawList) ? rawList : []).forEach(raw => {
    const item = _assetRefNorm(raw);
    if (!item || _workbenchRefDupe(item)) return;
    workbenchAssetRefs.unshift(item);
    added.push(item);
  });
  if (workbenchAssetRefs.length > WORKBENCH_ASSET_REFS_MAX) {
    workbenchAssetRefs.length = WORKBENCH_ASSET_REFS_MAX;
  }
  const kept = new Set(workbenchAssetRefs.map(x => x && x.id));
  const addedKept = added.filter(x => kept.has(x.id));
  if (addedKept.length) {
    saveWorkbenchAssetRefs();
    emitAppEvent('assets-change', { counts: _assetRefsCounts() });
  }
  return addedKept;
}
function addWorkbenchAssetRef(raw) {
  const item = _assetRefNorm(raw);
  if (!item) return null;
  const dupe = _workbenchRefDupe(item);
  if (dupe) {
    emitAppEvent('assets-change', { counts: _assetRefsCounts() });
    return dupe;
  }
  const added = addWorkbenchAssetRefs([item]);
  return added[0] || item;
}
function updateWorkbenchAssetRef(id, patch = {}) {
  const it = workbenchAssetRefs.find(x => x.id === String(id));
  if (!it) return null;
  if (patch && patch.category && WORKBENCH_ASSET_REF_CATEGORIES.includes(String(patch.category))) {
    it.category = String(patch.category);
  }
  if (patch && typeof patch.note === 'string') it.note = patch.note.slice(0, 240);
  if (patch && typeof patch.name === 'string' && patch.name.trim()) it.name = patch.name.trim().slice(0, 120);
  saveWorkbenchAssetRefs();
  emitAppEvent('assets-change', { counts: _assetRefsCounts() });
  return it;
}
function removeWorkbenchAssetRef(id) {
  const idx = workbenchAssetRefs.findIndex(x => x.id === String(id));
  if (idx < 0) return false;
  workbenchAssetRefs.splice(idx, 1);
  saveWorkbenchAssetRefs();
  emitAppEvent('assets-change', { counts: _assetRefsCounts() });
  return true;
}
// 资产中心：批量删除参考素材（按 id 集合移除并持久化）。
function removeWorkbenchAssetRefs(ids) {
  const set = new Set((Array.isArray(ids) ? ids : []).map(x => String(x)));
  if (!set.size) return 0;
  const before = workbenchAssetRefs.length;
  workbenchAssetRefs = workbenchAssetRefs.filter(x => !set.has(String(x && x.id)));
  const removed = before - workbenchAssetRefs.length;
  if (removed > 0) {
    saveWorkbenchAssetRefs();
    emitAppEvent('assets-change', { counts: _assetRefsCounts() });
  }
  return removed;
}
// 资产中心：一键清空参考素材库（本地持久化列表）。
function clearWorkbenchAssetRefs() {
  const n = workbenchAssetRefs.length;
  if (!n) return 0;
  workbenchAssetRefs = [];
  saveWorkbenchAssetRefs();
  emitAppEvent('assets-change', { counts: _assetRefsCounts() });
  return n;
}
function applyWorkbenchAssetRefToStoryboard(id) {
  const it = workbenchAssetRefs.find(x => x.id === String(id));
  if (!it) return { ok: false, reason: 'missing' };
  if (_assetRefMediaType(it) === 'file') return { ok: false, reason: 'media' };
  if (_assetRefInStoryboard(it)) {
    toast(I18n.text('该参考素材已在全局参考图中'));
    return { ok: true, already: true };
  }
  if (shotsRefs.length >= 9) {
    toast(I18n.text('全局参考图最多支持 9 张'));
    return { ok: false, reason: 'full' };
  }
  const resolvedUrl = String(it.url || '').trim() || _assetUrlFromPath(it.path);
  if (!resolvedUrl) {
    toast(I18n.text('无法获取文件路径'));
    return { ok: false, reason: 'path' };
  }
  const added = addShotsRef({ path: it.path, url: resolvedUrl, name: it.name, media_type: it.media_type });
  if (!added) return { ok: false, reason: 'add' };
  toast(I18n.text('已加入故事板全局参考图'));
  return { ok: true, already: false };
}
const ASSET_PICK_TARGETS = {
  swapRole: { media: ['image'], multiple: false },
  swapVid: { media: ['video'], multiple: false },
  swapExtra: { media: ['image'], multiple: true },
  vidSingle: { media: ['image'], multiple: false },
  vidFirst: { media: ['image'], multiple: false },
  vidLast: { media: ['image'], multiple: false },
  vidMulti: { media: ['image', 'video', 'audio'], multiple: true },
  vidDub: { media: ['video'], multiple: false },
  vidExtend: { media: ['video', 'file'], multiple: false },
  vidCanvas: { media: ['video'], multiple: false },
  vidAudio: { media: ['audio'], multiple: false },
  shotsRef: { media: ['image'], multiple: true },
  imgRef: { media: ['image'], multiple: true },
  upscaleInput: { media: ['image', 'video'], multiple: false },
  refmodSrc: { media: ['image', 'video', 'audio'], multiple: true },
};

function _assetPickCfg(target) {
  const cfg = ASSET_PICK_TARGETS[String(target || '')];
  return cfg ? { media: cfg.media.slice(), multiple: !!cfg.multiple } : null;
}
function _assetPickRemaining(target, mediaType) {
  const mt = _assetRefMediaType({ media_type: mediaType });
  if (target === 'imgRef') return Math.max(0, 9 - ((state.image && state.image.refs) || []).length);
  if (target === 'swapExtra') return Math.max(0, 6 - ((state.swap && state.swap.extraRefs) || []).length);
  if (target === 'shotsRef') return Math.max(0, 9 - ((typeof shotsRefs !== 'undefined' && shotsRefs) || []).length);
  if (target === 'vidMulti') {
    const items = (state.video && state.video.multiItems) || [];
    const limit = mt === 'image' ? 9 : 16;
    return Math.max(0, limit - items.filter(x => _assetRefMediaType(x) === mt).length);
  }
  if (target === 'refmodSrc') return Math.max(0, 64 - ((typeof refmodDraftRefs !== 'undefined' && refmodDraftRefs) || []).length);
  return 1;
}
function _assetPickMediaPayload(it) {
  const mediaType = _assetRefMediaType(it);
  let path = String((it && it.path) || '').trim();
  let url = String((it && it.url) || '').trim();
  if (!path && url) {
    const idx = url.indexOf('/outputs/');
    if (idx >= 0) path = url.slice(idx + '/outputs/'.length);
    else {
      const m = url.match(/\/(uploads|videos|swaps|images|upscales)\/([^?#]+)$/i);
      if (m) {
        try { path = m[1] + '/' + decodeURIComponent(m[2]); } catch { path = m[1] + '/' + m[2]; }
      }
    }
  }
  if (!url && path) url = _assetUrlFromPath(path);
  const name = String((it && it.name) || (path ? path.split(/[\\/]/).pop() : '') || 'reference');
  return { path, url, orig_name: name, media_type: mediaType, meta: (it && it.meta) || null };
}
function openAssetPicker(target) {
  const cfg = _assetPickCfg(target);
  if (!cfg) return false;
  if (!Array.isArray(workbenchAssetRefs) || !workbenchAssetRefs.length) {
    try { loadWorkbenchAssetRefs(); } catch {}
  }
  assetPickState = { target: String(target), cfg, items: [], selected: new Set() };
  renderAssetPicker();
  try { openModal('assetPickModal'); } catch { return false; }
  return true;
}
function _assetPickFooter() {
  const st = assetPickState;
  if (!st) return;
  const summary = document.getElementById('assetPickSummary');
  const confirmBtn = document.getElementById('assetPickConfirm');
  if (summary) summary.textContent = (st.title || I18n.text('参考素材库')) + ' · ' + st.selected.size + ' / ' + st.items.length;
  if (confirmBtn) confirmBtn.disabled = st.selected.size === 0;
}

function _syncAssetPickerSelectionUi() {
  const st = assetPickState;
  if (!st) return;
  // P-1: update only selection state in place; do not rebuild the grid (videos/images reload).
  const body = document.getElementById('assetPickBody');
  if (body) {
    body.querySelectorAll('.asset-pick-card').forEach(card => {
      const key = String(card.getAttribute('data-pick-id') || '');
      const sel = st.selected.has(key);
      card.classList.toggle('selected', sel);
      card.setAttribute('aria-pressed', sel ? 'true' : 'false');
    });
  }
  _assetPickFooter();
}

function renderAssetPicker() {
  const st = assetPickState;
  if (!st) return;
  const hint = document.getElementById('assetPickHint');
  const body = document.getElementById('assetPickBody');
  st.title = I18n.text('参考素材库') + ' · ' + I18n.text(dropTargetLabel(st.target));
  if (hint) hint.textContent = st.title;
  if (body) {
    const view = getWorkbenchAssetRefsView({ media_type: st.cfg.media.length === 1 ? st.cfg.media[0] : 'all' });
    const items = (Array.isArray(view.items) ? view.items : []).filter(it => st.cfg.media.includes(_assetRefMediaType(it)));
    st.items = items;
    for (const id of Array.from(st.selected)) {
      if (!items.some(it => String(it.id) === String(id))) st.selected.delete(id);
    }
    const catLabels = { character: '角色', scene: '场景', prop: '道具', other: '其他' };
    const mtLabels = { image: '图片', video: '视频', audio: '音频', file: '潜空间片段' };
    if (!items.length) {
      body.innerHTML = '<div class="asset-pick-empty">' + esc(I18n.text('请先在资产中心导入参考素材')) + '</div>';
    } else {
      body.innerHTML = '<div class="asset-pick-grid">' + items.map(it => {
        const id = String(it.id);
        const mt = _assetRefMediaType(it);
        const sel = st.selected.has(id);
        let thumb = '<img src="' + esc(it.url || '') + '" alt="" loading="lazy" />';
        if (mt === 'video') {
          const poster = String(it.thumb_url || '').trim();
          thumb = poster
            ? '<img src="' + esc(poster) + '" alt="" loading="lazy" />'
            : '<video src="' + esc(it.url || '') + '" muted playsinline preload="metadata"></video>';
        } else if (mt === 'audio') thumb = '<svg viewBox="0 0 24 24" width="38" height="38" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>';
        else if (mt === 'file') thumb = '<svg viewBox="0 0 24 24" width="38" height="38" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/></svg>';
        const cat = WORKBENCH_ASSET_REF_CATEGORIES.includes(it.category) ? it.category : 'other';
        return '<button type="button" class="asset-pick-card' + (sel ? ' selected' : '') + '" data-pick-id="' + esc(id) + '" aria-pressed="' + (sel ? 'true' : 'false') + '" onclick="toggleAssetPickItem(this.getAttribute(\'data-pick-id\'))">' +
          '<div class="asset-pick-th">' + thumb + '</div>' +
          '<div class="asset-pick-name" title="' + esc(it.name || '') + '">' + esc(it.name || '') + '</div>' +
          '<div class="asset-pick-meta"><span class="asset-pick-badge">' + esc(I18n.text(mtLabels[mt] || '图片')) + '</span><span class="asset-pick-badge">' + esc(I18n.text(catLabels[cat] || '其他')) + '</span></div>' +
          '</button>';
      }).join('') + '</div>';
    }
    _assetPickFooter();
  }
}

function _assetPickTargetList(target) {
  if (target === 'imgRef') return (state.image && state.image.refs) || [];
  if (target === 'swapExtra') return (state.swap && state.swap.extraRefs) || [];
  if (target === 'shotsRef') return (typeof shotsRefs !== 'undefined' && shotsRefs) || [];
  if (target === 'vidMulti') return (state.video && state.video.multiItems) || [];
  if (target === 'refmodSrc') return (typeof refmodDraftRefs !== 'undefined' && refmodDraftRefs) || [];
  return null;
}
function _assetPickTargetCount(target) {
  const list = _assetPickTargetList(target);
  return list ? list.length : 0;
}
function _assetPickTargetHasItem(target, payload) {
  const list = _assetPickTargetList(target);
  if (!list || !payload) return false;
  const p = String(payload.path || '');
  const u = String(payload.url || '');
  return list.some(x => x && ((p && x.path === p) || (u && x.url === u)));
}

function _assetPickCapacityToast(target, mediaType) {
  const mt = _assetRefMediaType({ media_type: mediaType });
  if (target === 'vidMulti') {
    if (mt === 'video') toast(I18n.text('多视频参考上限为 16 个视频'));
    else if (mt === 'audio') toast(I18n.text('多参模式最多支持 16 个参考音频'));
    else toast(I18n.text('多参模式最多支持 9 张参考图片'));
  } else if (target === 'shotsRef') {
    toast(I18n.text('全局参考图最多支持 9 张'));
  } else if (target === 'imgRef') {
    toast(I18n.text('参考图片最多支持 9 张'));
  } else if (target === 'swapExtra') {
    toast(I18n.text('换人附加参考图最多支持 6 张'));
  } else if (target === 'refmodSrc') {
    toast(I18n.text('RefMod 参考素材最多支持 64 个'));
  }
}
function toggleAssetPickItem(id) {
  const st = assetPickState;
  if (!st) return;
  const key = String(id);
  const it = st.items.find(x => String(x.id) === key);
  if (!it) return;
  if (st.selected.has(key)) {
    st.selected.delete(key);
    _syncAssetPickerSelectionUi();
    return;
  }
  if (!st.cfg.multiple) {
    st.selected.clear();
    st.selected.add(key);
    _syncAssetPickerSelectionUi();
    return;
  }
  const payload = _assetPickMediaPayload(it);
  if (_assetPickTargetHasItem(st.target, payload)) {
    if (st.target === 'shotsRef') toast(I18n.text('该参考素材已在全局参考图中'));
    return;
  }
  const mt = _assetRefMediaType(it);
  const remaining = _assetPickRemaining(st.target, mt);
  const sameSelected = st.items.filter(x => st.selected.has(String(x.id)) && _assetRefMediaType(x) === mt).length;
  if (sameSelected >= remaining) {
    _assetPickCapacityToast(st.target, mt);
    return;
  }
  st.selected.add(key);
  _syncAssetPickerSelectionUi();
}
function confirmAssetPick() {
  const st = assetPickState;
  if (!st) return 0;
  const picked = st.items.filter(it => st.selected.has(String(it.id)));
  if (!picked.length) return 0;
  let added = 0;
  picked.forEach(it => {
    const payload = _assetPickMediaPayload(it);
    if (!payload.path && !payload.url) return;
    const before = st.cfg.multiple ? _assetPickTargetCount(st.target) : 0;
    try {
      applyUploadedFile(st.target, payload);
      if (!st.cfg.multiple || _assetPickTargetCount(st.target) > before) added++;
    } catch (e) {}
  });
  try { if (typeof updateCli === 'function') updateCli(); } catch {}
  try { if (typeof scheduleWorkspacePrefsSave === 'function') scheduleWorkspacePrefsSave(); } catch {}
  try { closeModal('assetPickModal'); } catch {}
  if (added > 0) toast(I18n.text('已加入') + ' ' + added + ' ' + I18n.text('参考素材'));
  assetPickState = null;
  return added;
}
function applyWorkbenchAssetRefToTarget(id, target) {
  const cfg = _assetPickCfg(target);
  if (!cfg) return { ok: false, reason: 'target' };
  const it = workbenchAssetRefs.find(x => String(x.id) === String(id));
  if (!it) return { ok: false, reason: 'missing' };
  const mt = _assetRefMediaType(it);
  if (!cfg.media.includes(mt)) return { ok: false, reason: 'media' };
  const payload = _assetPickMediaPayload(it);
  if (!payload.path && !payload.url) return { ok: false, reason: 'path' };
  if (cfg.multiple) {
    if (_assetPickTargetHasItem(String(target), payload)) return { ok: false, reason: 'duplicate' };
    if (_assetPickRemaining(String(target), mt) <= 0) return { ok: false, reason: 'full' };
  }
  applyUploadedFile(String(target), payload);
  try { if (typeof updateCli === 'function') updateCli(); } catch {}
  try { if (typeof scheduleWorkspacePrefsSave === 'function') scheduleWorkspacePrefsSave(); } catch {}
  return { ok: true, target: String(target) };
}
function usePromptLibraryEntry(scope, id) {
  const list = scope === 'temp' ? (promptBank.temp || []) : (promptBank.saved || []);
  const item = list.find(x => String(x.id) === String(id));
  if (!item) return false;
  const k = ['video', 'swap', 'image'].includes(String(item.kind || '')) ? String(item.kind) : task;
  if (task !== k) setTask(k);
  applyPromptEntry(k, item.text || '');
  return true;
}
function getWorkbenchModelsView() {
  const ms = getModelSummary();
  const m = appStatus?.models || {};
  const mapMod = (x, fallback) => ({
    name: String((x && (x.name || x.filename || x.id)) || fallback || ''),
    role: String((x && (x.role || x.kind)) || ''),
    precision: String((x && (x.precision || x.quant || x.badge)) || ''),
    sizeMb: x && x.size_mb != null && Number.isFinite(Number(x.size_mb)) ? Number(x.size_mb) : null,
    path: String((x && x.path) || ''),
  });
  const recipesView = getRecipeView({ group: 'all' });
  return {
    model: ms,
    dits: (Array.isArray(m.available_dit) ? m.available_dit : []).slice(0, 40).map((x, i) => mapMod(x, 'dit-' + i)),
    loras: (Array.isArray(m.available_loras) ? m.available_loras : []).slice(0, 60).map((x, i) => mapMod(x, 'lora-' + i)),
    refmods: (Array.isArray(m.available_refmods) ? m.available_refmods : []).map((x, i) => ({
      name: String((x && x.name) || ('refmod-' + i)),
      sizeMb: x && x.size_mb != null ? Number(x.size_mb) : null,
      path: String((x && x.path) || ''),
    })),
    recipes: recipesView.items,
    recipeCounts: recipesView.counts,
  };
}
function getWorkbenchAssetOverview() {
  const works = getGalleryCounts();
  const refs = _assetRefsCounts();
  const prompts = getPromptLibraryCounts();
  const ms = getModelSummary();
  const rec = getRecipeView({ group: 'all' });
  return {
    works,
    refs,
    prompts,
    models: ms,
    recipes: rec.counts,
  };
}
function addShotsRef(item) {
  if (!item || !item.url) return false;
  if (shotsRefs.length >= 9) { toast(I18n.text('全局参考图最多支持 9 张')); return false; }
  const exists = shotsRefs.some(r => (r.url || r.path) === (item.url || item.path));
  if (!exists) shotsRefs.push(item);
  saveShotsRefsToPrefs();
  renderShotsRefs();
  scheduleWorkspacePrefsSave();
  // Workbench: every reference entering storyboard global refs is auto-registered in the reusable asset library.
  try {
    const itemName = String(item.name || (item.path ? String(item.path).split(/[\\/]/).pop() : '') || 'reference');
    addWorkbenchAssetRef({ path: item.path || '', url: item.url || '', name: itemName, media_type: item.media_type || 'image', category: 'other' });
  } catch (e) {}
  return true;
}
function removeShotsRef(idx) {
  shotsRefs.splice(idx, 1);
  saveShotsRefsToPrefs();
  renderShotsRefs();
  scheduleWorkspacePrefsSave();
}
function renderShotsRefs() {
  const box = document.getElementById('shotsRefsChips');
  if (box) {
    box.innerHTML = shotsRefs.map((r, i) =>
    `<span class="ref-chip"><img src="${esc(r.url)}" alt="ref"/><button type="button" onclick="removeShotsRef(${i})">×</button></span>`
    ).join('');
  }
  try { if (typeof getProductionSummary === 'function') emitAppEvent('production-change', getProductionSummary()); } catch (e) {}
}
// BASE-03 清除预览：仅清空右侧预览区，不删本地文件。
function clearPreview() {
  ['imgMainOut', 'vidMainOut', 'swapMainOut'].forEach(id => {
    const el = document.getElementById?.(id);
    if (!el) return;
    if (el.tagName === 'IMG') el.removeAttribute('src'); else try { el.pause?.(); el.removeAttribute('src'); } catch {}
  });
  activeStageItem = null;
  toast(I18n.text('仅清空右侧预览区，不删除本地文件'));
}

/* ================= v0.5.2: OFFICIAL NOTICE / INTEGRITY / QUEUE BEHAVIOR ================= */
function _fmtAutoShutdownRemain(sec) {
  const n = Math.max(0, Math.ceil(Number(sec) || 0));
  const m = Math.floor(n / 60), s = n % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function _currentAutoShutdownSnap() {
  const a = appStatus?.auto_shutdown || {};
  if (!a.countdown_active) return a;
  let remaining = Number(a.remaining_sec || 0);
  if (a.shutdown_at_epoch) {
    const now = Date.now() / 1000;
    remaining = Math.max(0, Math.ceil(Number(a.shutdown_at_epoch) - now));
  }
  return { ...a, remaining_sec: remaining };
}

let _lastAutoShutdownSig = '';
let _autoShutdownTimer = null;
function _syncAutoShutdownTicker(a) {
  if (a && a.countdown_active) {
    if (!_autoShutdownTimer) {
      _autoShutdownTimer = setInterval(updateAutoShutdownUi, 1000);
    }
  } else if (_autoShutdownTimer) {
    clearInterval(_autoShutdownTimer);
    _autoShutdownTimer = null;
  }
}
function updateAutoShutdownUi() {
  const a = _currentAutoShutdownSnap();
  _syncAutoShutdownTicker(a);
  // Skip repeated DOM writes while idle; remaining_sec changes drive countdown refreshes.
  const sig = `${a.countdown_active ? 1 : 0}|${a.remaining_sec || 0}|${a.enabled ? 1 : 0}|${a.delay_sec || ''}`;
  if (sig === _lastAutoShutdownSig) return;
  _lastAutoShutdownSig = sig;
  const pill = document.getElementById('autoShutdownPill');
  if (pill) {
    if (a.countdown_active) {
      pill.classList.remove('hidden');
      const pillLbl = document.getElementById('autoShutdownPillLbl');
      const statusText = `自动关机 ${_fmtAutoShutdownRemain(a.remaining_sec)}（点击取消）`;
      if (pillLbl) pillLbl.textContent = statusText;
      else pill.textContent = statusText;
    } else {
      pill.classList.add('hidden');
    }
  }
  const statusEl = document.getElementById('cfgAutoShutdownStatus');
  if (statusEl) {
    if (a.countdown_active) {
      statusEl.textContent = `倒计时中：将在 ${_fmtAutoShutdownRemain(a.remaining_sec)} 后自动关机（延迟 ${a.delay_sec || 180} 秒），点击“取消定时关机”可随时中止`;
    } else if (a.enabled) {
      statusEl.textContent = `已启用：队列排空后将在 ${a.delay_sec || 180} 秒后自动关机`;
    } else {
      statusEl.textContent = '自动关机未启用';
    }
  }
  const sel = document.getElementById('cfgAutoShutdownDelay');
  if (sel && a.delay_sec && document.activeElement !== sel) sel.value = String(a.delay_sec);
  const en = document.getElementById('cfgAutoShutdownEnabled');
  if (en && document.activeElement !== en) en.checked = !!a.enabled;
}

function renderQueueBehaviorFromStatus() {
  updateAutoShutdownUi();
  const n = appStatus?.notify || {};
  const noteEl = document.getElementById('cfgNotifyStatus');
  if (noteEl) {
    noteEl.textContent = n.last_sent_at
      ? `最近一次桌面通知：${n.last_title || ''} ${n.last_error ? ('（' + n.last_error + '）') : ''}`
      : '提示音与桌面通知在队列全部完成后触发；桌面通知需系统允许 PowerShell Toast。';
  }
}

async function applyAutoShutdownSettings() {
  const enabled = !!document.getElementById('cfgAutoShutdownEnabled')?.checked;
  const delay_sec = Number(document.getElementById('cfgAutoShutdownDelay')?.value || 180);
  try {
    const res = await apiJson('/api/queue/auto-shutdown', {
      method: 'POST',
      body: JSON.stringify({ enabled, delay_sec })
    });
    if (appStatus) appStatus.auto_shutdown = res.auto_shutdown || res;
    updateAutoShutdownUi();
    toast(enabled ? `已开启队列结束后自动关机（${delay_sec} 秒延迟）` : '已关闭自动关机');
  } catch (err) { toast(err.message); }
}

async function cancelAutoShutdown() {
  try {
    const res = await apiJson('/api/queue/auto-shutdown/cancel', {
      method: 'POST',
      body: JSON.stringify({ disable: true })
    });
    if (appStatus) appStatus.auto_shutdown = res.auto_shutdown || res;
    updateAutoShutdownUi();
    toast('已取消定时关机');
  } catch (err) { toast(err.message); }
}

async function testQueueNotify(kind = 'both') {
  try {
    const res = await apiJson('/api/notify/test', {
      method: 'POST',
      body: JSON.stringify({ kind })
    });
    if (appStatus && res.notify) appStatus.notify = res.notify;
    renderQueueBehaviorFromStatus();
    if (res.ok) toast(kind === 'sound' ? '已播放测试提示音' : (kind === 'desktop' ? '已发送测试桌面通知' : '已播放提示音并发送测试桌面通知'));
    else toast('测试通知失败：' + (res.error || '请检查系统通知权限'));
  } catch (err) { toast(err.message); }
}

function syncIntegrityStatus(statusObj) {
  const st = statusObj || appStatus || {};
  const integ = st.integrity || {};
  if (integ.ok === false) {
    showIntegrityAlarmModal(integ);
  }
}

function showIntegrityAlarmModal(integ) {
  const data = integ || appStatus?.integrity || {};
  const reasonEl = document.getElementById('integrityAlarmReason');
  if (reasonEl) reasonEl.textContent = data.alarm_message || data.reason || '本地完整性校验未通过，已暂停任务执行！';
  const list = Array.isArray(data.tampered_files) ? data.tampered_files : [];
  const wrapEl = document.getElementById('integrityTamperedWrap');
  const listEl = document.getElementById('integrityTamperedList');
  if (wrapEl) wrapEl.style.display = list.length ? 'block' : 'none';
  if (listEl) listEl.textContent = list.join('、');
  try { openModal('integrityAlarmModal'); } catch {}
}

async function reverifyStudioIntegrity() {
  const btn = document.getElementById('btnReverifyIntegrity');
  if (btn) { btn.disabled = true; btn.textContent = '校验中...'; }
  try {
    const res = await apiJson('/api/integrity/verify', {
      method: 'POST',
      body: JSON.stringify({ force_remote: true })
    });
    if (appStatus) appStatus.integrity = res;
    if (res.ok) {
      try { closeModal('integrityAlarmModal'); } catch {}
      toast('完整性校验通过');
    } else {
      showIntegrityAlarmModal(res);
    }
  } catch (err) { toast(err.message); }
  finally { if (btn) { btn.disabled = false; btn.textContent = '重新校验'; } }
}

// P-6: the 1s countdown ticker is started on demand only while a shutdown countdown is active
// (see _syncAutoShutdownTicker); idle app installs no permanent interval.
try { updateAutoShutdownUi(); } catch {}

/* ================= T6: REAL SHELL FEATURE QUERIES / ACTIONS =================
 * Read-only/action wrappers over existing backend routes (router.rs) and real frontend state
 * (galleryItems / historyItems / queueSnap / promptBank / recipes / appStatus / lastHwData / state).
 * No business logic duplicated into shells, no fabricated data/counts/demo paths.
 * Exposed as global functions + window.TelaApp.features.* (+ TelaApp.getGallery/getRecipes/getQueueSummary).
 * ========================================================================== */

/* ---- gallery view: real type/star/search/sort/pagination over galleryItems ---- */
function _t6NameOf(item) {
  return String((item && (item.name || item.rel || item.title)) || '');
}

function _t6GalleryAll() {
  if (Array.isArray(galleryItemsAll)) return galleryItemsAll;
  return Array.isArray(galleryItems) ? galleryItems : [];
}

function getGalleryCounts(list) {
  const arr = Array.isArray(list) ? list : _t6GalleryAll();
  const counts = { all: arr.length, swap: 0, video: 0, image: 0, upscale: 0, starred: 0 };
  arr.forEach(g => {
    if (!g) return;
    const k = String(g.kind || '').toLowerCase();
    if (Object.prototype.hasOwnProperty.call(counts, k) && k !== 'all' && k !== 'starred') counts[k]++;
    if (g.starred) counts.starred++;
  });
  return counts;
}

function sortGalleryItems(list, sort) {
  const arr = Array.isArray(list) ? list.slice() : [];
  const mode = String(sort || 'newest').toLowerCase();
  if (mode === 'name') {
    return arr.sort((a, b) => {
      const an = _t6NameOf(a), bn = _t6NameOf(b);
      const al = an.toLowerCase(), bl = bn.toLowerCase();
      if (al < bl) return -1;
      if (al > bl) return 1;
      if (an < bn) return -1;
      if (an > bn) return 1;
      return 0;
    });
  }
  // newest first: real mtime desc; ties keep original backend order (stable).
  return arr.map((item, idx) => ({ item, idx })).sort((x, y) => {
    const xm = Number(x.item && x.item.mtime);
    const ym = Number(y.item && y.item.mtime);
    const xv = Number.isFinite(xm) ? xm : 0;
    const yv = Number.isFinite(ym) ? ym : 0;
    if (yv !== xv) return yv - xv;
    return x.idx - y.idx;
  }).map(x => x.item);
}

function _t6GallerySearchText(g) {
  if (!g) return '';
  const meta = g.meta || {};
  const params = meta.params || {};
  return [g.name, g.rel, meta.title, meta.prompt, params.prompt, g.time_str]
    .filter(Boolean).join(' ').toLowerCase();
}

function getGalleryView(opts = {}) {
  const o = opts || {};
  let kind = String(o.kind || 'all').toLowerCase();
  let starred = !!(o.starred || o.starredOnly || o.onlyStarred || o.star === true || o.fav === true);
  if (kind === 'star' || kind === 'starred' || kind === 'fav' || kind === 'favorites') { starred = true; kind = 'all'; }
  const rawSearch = String(o.search != null ? o.search : (o.q != null ? o.q : (o.query || ''))).trim();
  const q = rawSearch.toLowerCase();
  const sort = String(o.sort || 'newest').toLowerCase() === 'name' ? 'name' : 'newest';
  const all = _t6GalleryAll();
  let list = all.filter(g => {
    if (!g) return false;
    if (kind && kind !== 'all' && kind !== '*' && String(g.kind || '').toLowerCase() !== kind) return false;
    if (starred && !g.starred) return false;
    if (q && !_t6GallerySearchText(g).includes(q)) return false;
    return true;
  });
  list = sortGalleryItems(list, sort);
  const rawPageSize = o.pageSize != null ? o.pageSize : o.page_size;
  const pageSize = Math.max(1, Math.min(200, Math.floor(Number(rawPageSize) || GAL_PAGE_SIZE)));
  const total = list.length;
  const totalPages = Math.max(1, Math.ceil(total / pageSize));
  let page = Math.floor(Number(o.page) || 1);
  if (page < 1) page = 1;
  if (page > totalPages) page = totalPages;
  const start = (page - 1) * pageSize;
  return {
    items: list.slice(start, start + pageSize),
    total, page, pageSize, totalPages,
    hasMore: page < totalPages,
    counts: getGalleryCounts(all),
    filter: { kind: kind || 'all', starred, search: rawSearch, sort },
  };
}

/* ---- history view: server /api/history only filters by kind in router.rs ---- */
function _t6HistoryTs(it) {
  const raw = (it && (it.finished_at || it.created_at)) || '';
  const t = Date.parse(raw);
  return Number.isFinite(t) ? t : 0;
}

function _t6HistoryAll() {
  if (Array.isArray(historyItemsAll)) return historyItemsAll;
  return Array.isArray(historyItems) ? historyItems : [];
}

function getHistoryCounts(list) {
  const arr = Array.isArray(list) ? list : _t6HistoryAll();
  const counts = { all: arr.length, done: 0, failed: 0, canceled: 0, todayDone: 0, byKind: { swap: 0, video: 0, image: 0, upscale: 0 } };
  const now = new Date();
  const y = now.getFullYear(), mo = now.getMonth(), d = now.getDate();
  arr.forEach(it => {
    if (!it) return;
    const st = String(it.status || '').toLowerCase();
    if (st === 'done') counts.done++;
    else if (st === 'failed') counts.failed++;
    else if (st === 'canceled' || st === 'cancelled') counts.canceled++;
    const k = String(it.kind || '').toLowerCase();
    if (Object.prototype.hasOwnProperty.call(counts.byKind, k)) counts.byKind[k]++;
    if (st === 'done') {
      const raw = it.finished_at || it.created_at || '';
      const dt = raw ? new Date(raw) : null;
      if (dt && !Number.isNaN(dt.getTime()) && dt.getFullYear() === y && dt.getMonth() === mo && dt.getDate() === d) counts.todayDone++;
    }
  });
  return counts;
}

function getHistoryView(opts = {}) {
  const o = opts || {};
  const source = Array.isArray(o.items) ? o.items : _t6HistoryAll();
  const kind = String(o.kind || o.type || 'all').toLowerCase();
  const status = String(o.status || 'all').toLowerCase();
  const rawSearch = String(o.search != null ? o.search : (o.q != null ? o.q : (o.query || ''))).trim();
  const q = rawSearch.toLowerCase();
  let list = source.filter(it => {
    if (!it) return false;
    if (kind && kind !== 'all' && String(it.kind || '').toLowerCase() !== kind) return false;
    if (status && status !== 'all' && String(it.status || '').toLowerCase() !== status) return false;
    if (q) {
      const txt = [it.id, it.title, it.prompt, it.output_name, it.output_rel, it.error].filter(Boolean).join(' ').toLowerCase();
      if (!txt.includes(q)) return false;
    }
    return true;
  });
  list = list.map((it, idx) => ({ it, idx, ts: _t6HistoryTs(it) })).sort((a, b) => {
    if (b.ts !== a.ts) return b.ts - a.ts;
    return a.idx - b.idx;
  }).map(x => x.it);
  const rawPageSize = o.pageSize != null ? o.pageSize : o.page_size;
  const pageSize = Math.max(1, Math.min(200, Math.floor(Number(rawPageSize) || 20)));
  const total = list.length;
  const totalPages = Math.max(1, Math.ceil(total / pageSize));
  let page = Math.floor(Number(o.page) || 1);
  if (page < 1) page = 1;
  if (page > totalPages) page = totalPages;
  const start = (page - 1) * pageSize;
  return {
    items: list.slice(start, start + pageSize),
    total, page, pageSize, totalPages,
    hasMore: page < totalPages,
    counts: getHistoryCounts(source),
    filter: { kind: kind || 'all', status: status || 'all', search: rawSearch },
  };
}

/* ---- queue summary: real queueSnap counts (same formula as core badge) ---- */
function getQueueSummary() {
  const snap = queueSnap || {};
  const active = snap.active || null;
  const pending = Array.isArray(snap.pending) ? snap.pending : [];
  const failed = Array.isArray(snap.failed) ? snap.failed : [];
  const systemTasks = Array.isArray(snap.system_tasks) ? snap.system_tasks : [];
  const pendingDownloads = Array.isArray(snap.pending_downloads) ? snap.pending_downloads : [];
  const totalQueued = Number.isFinite(Number(snap.total_queued))
    ? Number(snap.total_queued)
    : ((active ? 1 : 0) + pending.length);
  const historyNum = Number(snap.history_count);
  const counts = {
    active: active ? 1 : 0,
    pending: pending.length,
    pendingDownloads: pendingDownloads.length,
    failed: failed.length,
    systemTasks: systemTasks.length,
    totalQueued,
    history: Number.isFinite(historyNum) ? historyNum : (Array.isArray(historyItems) ? historyItems.length : 0),
    badge: totalQueued + pendingDownloads.length + failed.length,
    paused: !!snap.paused,
  };
  const running = !!(active || snap.system_busy || systemTasks.length || (appStatus && appStatus.task && appStatus.task.running));
  return {
    active, pending, failed, systemTasks, pendingDownloads,
    paused: !!snap.paused,
    systemBusy: !!snap.system_busy,
    running,
    counts,
  };
}

/* ---- production summary: real storyboard/global-ref/queue state for Workbench board ---- */
function getProductionSummary() {
  const shots = Array.isArray(state.video && state.video.shots) ? state.video.shots : [];
  const readyClips = shots.filter(sh => sh && (sh.clip_path || sh.clip_rel)).length;
  const refs = Array.isArray(shotsRefs) ? shotsRefs.length : 0;
  const q = getQueueSummary();
  return {
    task,
    mode,
    submode: (state.video && state.video.submode) || 'standard',
    shots: shots.length,
    readyClips,
    pendingClips: Math.max(0, shots.length - readyClips),
    refs,
    queue: q.counts.totalQueued,
    queueBadge: q.counts.badge,
    queueActive: q.counts.active,
    queuePending: q.counts.pending,
    queueRunning: q.running,
  };
}

/* ---- prompt library view over normalized promptBank ---- */
function _t6PromptEntry(raw, savedFlag, scope) {
  const it = raw && typeof raw === 'object' ? raw : {};
  const text = String(it.text || '');
  return {
    id: it.id != null ? String(it.id) : '',
    kind: String(it.kind || ''),
    text,
    title: String(it.title || text.slice(0, 30)),
    ts: it.ts != null ? it.ts : null,
    saved: savedFlag === true || it.saved === true,
    source: scope || (savedFlag ? 'saved' : 'temp'),
  };
}

function getPromptLibraryCounts() {
  const temp = Array.isArray(promptBank && promptBank.temp) ? promptBank.temp : [];
  const saved = Array.isArray(promptBank && promptBank.saved) ? promptBank.saved : [];
  const byKind = { video: 0, swap: 0, image: 0 };
  temp.concat(saved).forEach(it => {
    const k = String((it && it.kind) || '').toLowerCase();
    if (Object.prototype.hasOwnProperty.call(byKind, k)) byKind[k]++;
  });
  return { all: temp.length + saved.length, saved: saved.length, temp: temp.length, byKind };
}

function getPromptLibraryView(opts = {}) {
  const o = opts || {};
  let scope = String(o.scope || o.tab || 'saved').toLowerCase();
  if (!['saved', 'temp', 'all'].includes(scope)) scope = 'saved';
  const kind = String(o.kind || 'all').toLowerCase();
  const rawSearch = String(o.search != null ? o.search : (o.q != null ? o.q : (o.query || ''))).trim();
  const q = rawSearch.toLowerCase();
  const saved = (Array.isArray(promptBank && promptBank.saved) ? promptBank.saved : []).map(it => _t6PromptEntry(it, true, 'saved'));
  const temp = (Array.isArray(promptBank && promptBank.temp) ? promptBank.temp : []).map(it => _t6PromptEntry(it, false, 'temp'));
  const base = scope === 'saved' ? saved : (scope === 'temp' ? temp : saved.concat(temp));
  const items = base.filter(it => {
    if (kind && kind !== 'all' && it.kind.toLowerCase() !== kind) return false;
    if (q && !((it.title + ' ' + it.text + ' ' + it.kind).toLowerCase().includes(q))) return false;
    return true;
  });
  return {
    items,
    total: items.length,
    scope,
    filter: { scope, kind: kind || 'all', search: rawSearch },
    counts: getPromptLibraryCounts(),
  };
}

/* ---- import media entry: map prototype slots to real pickFile targets ---- */
function getImportSlotsForTask(taskKey) {
  const t = String(taskKey == null ? (task || '') : taskKey).toLowerCase();
  const slot = (target, accepts, multiple, primary) => ({ target, accepts, multiple: !!multiple, primary: !!primary });
  if (t === 'swap') return [
    slot('swapRole', 'image', false, true),
    slot('swapVid', 'video', false, false),
    slot('swapExtra', 'image', true, false),
    slot('swapMask', 'image', false, false),
    slot('swapControl', 'any', false, false),
  ];
  if (t === 'video') {
    const sub = String((state.video && state.video.submode) || 'standard').toLowerCase();
    const primaryMap = {
      standard: 'vidSingle',
      multiref: 'vidMulti',
      fl2va: 'vidFirst',
      inpaint: 'vidCanvas',
      shots: 'vidFirst',
      dub: 'vidDub',
      extend: 'vidExtend',
    };
    const primary = primaryMap[sub] || 'vidSingle';
    const all = [
      ['vidSingle', 'image', false],
      ['vidFirst', 'image', false],
      ['vidLast', 'image', false],
      ['vidMulti', 'any', true],
      ['vidCanvas', 'video', false],
      ['vidMask', 'any', false],
      ['vidAudio', 'audio', false],
      ['vidControl', 'any', false],
      ['vidDub', 'video', false],
      ['vidExtend', 'any', false],
      ['vidDetectCuts', 'video', false],
      ['shotsRef', 'image', false],
    ];
    const ordered = all.slice().sort((a, b) => (a[0] === primary ? 0 : 1) - (b[0] === primary ? 0 : 1));
    return ordered.map(([target, accepts, multiple]) => slot(target, accepts, multiple, target === primary));
  }
  if (t === 'image') return [
    slot('imgRef', 'image', true, true),
    slot('imgCanvas', 'image', false, false),
    slot('imgMask', 'image', false, false),
  ];
  if (t === 'upscale') return [slot('upscaleInput', 'any', false, true)];
  return [];
}

function getDefaultImportTarget(taskKey) {
  const slots = getImportSlotsForTask(taskKey == null ? task : taskKey);
  const primary = slots.find(s => s.primary);
  return primary ? primary.target : (slots.length ? slots[0].target : '');
}

// Real import action: delegates to existing pickFile(target) -> api_pick_file IPC -> api_upload/uploadBytes.
function pickTaskMedia(target) {
  const tgt = String(target || getDefaultImportTarget(task) || '');
  if (!tgt) return '';
  pickFile(tgt);
  return tgt;
}

/* ---- video cut detection: real /api/video/detect-cuts ---- */
const _T6_VIDEO_EXT_RE = /\.(mp4|mov|mkv|webm|avi)$/i;
function _t6BaseName(p) {
  return String(p || '').split(/[\\/]/).pop() || '';
}

async function detectVideoCuts(videoPath, opts = {}) {
  const p = String(videoPath || '').trim();
  if (!p) throw new Error('请先上传原动作视频');
  const body = { video_path: p };
  const th = opts && opts.threshold != null ? Number(opts.threshold) : NaN;
  if (Number.isFinite(th)) body.threshold = th;
  const res = await apiJson('/api/video/detect-cuts', { method: 'POST', body: JSON.stringify(body) });
  const cuts = Array.isArray(res && res.cuts) ? res.cuts : [];
  const segments = Array.isArray(res && res.segments) ? res.segments : [];
  return {
    ok: !res || res.ok !== false,
    cuts, segments,
    duration: Number((res && res.duration) || 0),
    fps: Number((res && res.fps) || 0),
  };
}

// Real picker entry used by storyboard detection: pickFile('vidDetectCuts') -> upload -> detect -> shots.
function pickCutDetectVideo() {
  triggerStoryboardDetectCuts();
  return 'vidDetectCuts';
}

function getCutDetectCandidates() {
  const out = [];
  const seen = new Set();
  const add = (source, p, name) => {
    const pathStr = String(p || '').trim();
    if (!pathStr || seen.has(pathStr)) return;
    seen.add(pathStr);
    out.push({ source, path: pathStr, name: String(name || _t6BaseName(pathStr)) });
  };
  add('swap', state.swap && state.swap.vidPath, state.swap && state.swap.vidName);
  const swapCtrl = state.swap && state.swap.controlMedia;
  if (swapCtrl && (_T6_VIDEO_EXT_RE.test(swapCtrl) || _T6_VIDEO_EXT_RE.test(state.swap.controlName || ''))) {
    add('swap', swapCtrl, state.swap.controlName);
  }
  add('video', state.video && state.video.singlePath, state.video && state.video.singleName);
  add('video', state.video && state.video.canvasPath, state.video && state.video.canvasName);
  add('video', state.video && state.video.extendClip, state.video && state.video.extendName);
  add('video', state.video && state.video.dubVideo, state.video && state.video.dubName);
  const multi = (state.video && Array.isArray(state.video.multiItems)) ? state.video.multiItems : [];
  multi.forEach(it => {
    if (!it) return;
    if (it.media_type === 'video' || _T6_VIDEO_EXT_RE.test(it.path || '') || _T6_VIDEO_EXT_RE.test(it.name || '')) {
      add('video', it.path, it.name);
    }
  });
  const vidCtrl = state.video && state.video.controlMedia;
  if (vidCtrl && (_T6_VIDEO_EXT_RE.test(vidCtrl) || _T6_VIDEO_EXT_RE.test(state.video.controlName || ''))) {
    add('video', vidCtrl, state.video.controlName);
  }
  const up = state.upscale || {};
  if (up.inputPath && (up.inputMediaType === 'video' || _T6_VIDEO_EXT_RE.test(up.inputPath) || _T6_VIDEO_EXT_RE.test(up.inputName || ''))) {
    add('upscale', up.inputPath, up.inputName);
  }
  return out;
}

/* ---- batch queue ops: serial orchestration over real per-item queue APIs ---- */
function _t6QueueIdList(ids) {
  return (Array.isArray(ids) ? ids : []).map(x => String(x == null ? '' : x).trim()).filter(Boolean);
}

async function cancelQueueTasks(ids) {
  const list = _t6QueueIdList(ids);
  const result = { requested: list.length, canceled: [], failed: [] };
  let lastSnap = null;
  for (const id of list) {
    try {
      const res = await apiJson('/api/queue/' + encodeURIComponent(id), { method: 'DELETE' });
      if (res && res.queue) lastSnap = res.queue;
      else if (res && Array.isArray(res.pending)) lastSnap = res;
      result.canceled.push(id);
    } catch (err) {
      result.failed.push({ id, error: String((err && err.message) || err) });
    }
  }
  if (lastSnap) applyQueueSnapshot(lastSnap);
  return result;
}

async function retryQueueTasks(ids) {
  const list = _t6QueueIdList(ids);
  const result = { requested: list.length, retried: [], failed: [] };
  let lastSnap = null;
  for (const id of list) {
    try {
      const res = await apiJson('/api/queue/' + encodeURIComponent(id) + '/retry', { method: 'POST' });
      if (res && res.queue) lastSnap = res.queue;
      result.retried.push(id);
    } catch (err) {
      result.failed.push({ id, error: String((err && err.message) || err) });
    }
  }
  if (lastSnap) applyQueueSnapshot(lastSnap);
  if (result.retried.length && !sseSource) { try { startTaskWatch(true); } catch {} }
  return result;
}

/* ---- real storyboard JSON export from state.video.shots (no backend needed) ---- */
function _t6ShotsExportPayload() {
  const shots = (state.video && Array.isArray(state.video.shots) ? state.video.shots : []).map(s => {
    const out = {
      prompt: String((s && s.prompt) || ''),
      seconds: Number((s && s.seconds) || 5),
      chain: !(s && s.chain === false),
    };
    if (s && s.frames != null) out.frames = Number(s.frames);
    if (s && s.first_frame) out.first_frame = String(s.first_frame);
    if (s && s.last_frame) out.last_frame = String(s.last_frame);
    if (s && s.refmod != null) out.refmod = s.refmod;
    return out;
  });
  return { version: 1, shots };
}

function exportShotsJson() {
  const payload = _t6ShotsExportPayload();
  const json = JSON.stringify(payload, null, 2);
  const result = { ok: true, filename: 'storyboard.json', json, downloaded: false };
  try {
    if (typeof Blob === 'function' && typeof URL !== 'undefined' && typeof URL.createObjectURL === 'function' && document && typeof document.createElement === 'function') {
      const blob = new Blob([json], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = 'storyboard.json';
      if (a.style) a.style.display = 'none';
      document.body?.appendChild?.(a);
      if (typeof a.click === 'function') a.click();
      if (typeof a.remove === 'function') a.remove();
      else a.parentNode?.removeChild?.(a);
      result.downloaded = true;
      try { setTimeout(() => { try { URL.revokeObjectURL?.(url); } catch {} }, 1500); } catch {}
    }
  } catch (err) {
    result.error = String((err && err.message) || err);
  }
  return result;
}

/* ---- recipes view over real recipes state ---- */
function getRecipeView(opts = {}) {
  const o = opts || {};
  let group = String(o.group || o.filter || 'all').toLowerCase();
  if (!['all', 'builtin', 'custom', 'comfy'].includes(group)) group = 'all';
  const arr = Array.isArray(recipes) ? recipes : [];
  const norm = arr.map(r => {
    const raw = r && typeof r === 'object' ? r : {};
    const builtin = raw.builtin === true;
    const comfy = String(raw.source || '').toLowerCase() === 'comfyui';
    return {
      id: String(raw.id || ''),
      name: String(raw.name || raw.id || ''),
      builtin,
      comfy,
      source: String(raw.source || ''),
      badge: String(raw.badge || ''),
      desc: String(raw.desc || ''),
      shortName: String(raw.short_name || raw.name || raw.id || ''),
      shortSub: String(raw.short_sub || raw.badge || ''),
      params: raw.params && typeof raw.params === 'object' ? raw.params : {},
    };
  });
  const counts = {
    all: norm.length,
    builtin: norm.filter(r => r.builtin).length,
    custom: norm.filter(r => !r.builtin && !r.comfy).length,
    comfy: norm.filter(r => r.comfy).length,
  };
  let items = norm;
  if (group === 'builtin') items = norm.filter(r => r.builtin);
  else if (group === 'custom') items = norm.filter(r => !r.builtin && !r.comfy);
  else if (group === 'comfy') items = norm.filter(r => r.comfy);
  return {
    items,
    total: items.length,
    counts,
    group,
    activeRecipeId: String(activeRecipeId || ''),
  };
}

/* ---- model / hardware / aggregate real counts ---- */
function getModelSummary() {
  const st = appStatus || {};
  const models = st.models || {};
  const cat = Array.isArray(models.catalog) ? models.catalog : [];
  const installedFromCat = cat.filter(it => it && it.installed).length;
  const installed = Number.isFinite(Number(models.installed_count)) ? Number(models.installed_count) : installedFromCat;
  const totalNum = Number(models.total_count);
  const total = Number.isFinite(totalNum) && totalNum > 0 ? totalNum : cat.length;
  const env = st.env || {};
  const doc = env.doctor || {};
  const gpus = Array.isArray(env.gpus) ? env.gpus : [];
  const gpu0 = gpus[0] || {};
  const ready = modelReadiness && typeof modelReadiness.ready === 'boolean' ? modelReadiness.ready : null;
  return {
    installed, total,
    catalogCount: cat.length,
    ready,
    reasons: Array.isArray(modelReadiness && modelReadiness.reasons) ? modelReadiness.reasons.slice() : [],
    availableDitCount: Array.isArray(models.available_dit) ? models.available_dit.length : 0,
    availableLoraCount: Array.isArray(models.available_loras) ? models.available_loras.length : 0,
    refmodCount: Array.isArray(models.available_refmods) ? models.available_refmods.length : 0,
    gpuName: String(doc.gpu_name || gpu0.name || ''),
    vramTotalGb: doc.vram_total_gb != null ? Number(doc.vram_total_gb) : (gpu0.vram_total_gb != null ? Number(gpu0.vram_total_gb) : null),
    modelSource: String((st.config && st.config.model_source) || ''),
    modelsDir: String((st.config && st.config.models_dir) || ''),
  };
}

function getHardwareSummary() {
  const raw = lastHwData || (appStatus && appStatus.hw) || null;
  const hwError = !!(raw && raw.__hwError);
  const d = hwError ? null : raw;
  const g = (d && d.gpu) || {};
  const numOrNull = v => (v != null && v !== '' && Number.isFinite(Number(v))) ? Number(v) : null;
  const doctor = hwError ? {} : ((appStatus && appStatus.env && appStatus.env.doctor) || {});
  const gpuOk = !!g.ok;
  const memUsed = gpuOk ? numOrNull(g.mem_used_gb) : null;
  const memTotal = gpuOk ? numOrNull(g.mem_total_gb) : null;
  const vramPct = (memUsed != null && memTotal) ? Number(((memUsed * 100) / memTotal).toFixed(1)) : null;
  const cpu = (d && d.cpu) || {};
  const ram = (d && d.ram) || {};
  const ramTotal = numOrNull(ram.total_gb);
  const ramUsed = numOrNull(ram.used_gb);
  const ramPctRaw = numOrNull(ram.pct);
  const ramPct = ramPctRaw != null ? Number(ramPctRaw.toFixed(1))
    : ((ramUsed != null && ramTotal) ? Number(((ramUsed * 100) / ramTotal).toFixed(1)) : null);
  return {
    ok: !!(d && d.ok !== false && (gpuOk || cpu.pct != null || ram.total_gb != null)),
    gpuOk,
    gpuUtil: gpuOk ? numOrNull(g.util) : null,
    gpuTemp: gpuOk ? numOrNull(g.temp) : null,
    gpuPower: gpuOk ? numOrNull(g.power) : null,
    gpuName: String(g.device || doctor.gpu_name || ''),
    vramUsedGb: memUsed,
    vramTotalGb: memTotal,
    vramPct,
    cpuPct: numOrNull(cpu.pct),
    ramUsedGb: ramUsed,
    ramTotalGb: ramTotal,
    ramPct,
    runText: String((d && d.run && d.run.text) || ''),
    runDetail: String((d && d.run && d.run.detail) || ''),
  };
}

function getThemeState() {
  const pref = getThemePref();
  return { pref, effective: resolveEffectiveTheme(pref) };
}

function getLanguageOptions() {
  const sel = document.getElementById('languageSelect');
  if (!sel || !sel.options) return [];
  const out = [];
  for (let i = 0; i < sel.options.length; i++) {
    const opt = sel.options[i];
    const value = String(opt.value || '');
    if (!value) continue;
    out.push({ value, label: String(opt.textContent || value), source: opt.getAttribute('data-language-source') || '' });
  }
  return out;
}

function getFeatureCounts() {
  const queue = getQueueSummary();
  const recipeView = getRecipeView();
  return {
    task,
    mode,
    activeRecipeId: String(activeRecipeId || ''),
    queue: queue.counts,
    isRunning: queue.running,
    gallery: getGalleryCounts(),
    history: getHistoryCounts(),
    prompts: getPromptLibraryCounts(),
    recipes: recipeView.counts,
    models: getModelSummary(),
    skin: getUiSkin(),
    theme: getThemePref(),
    language: (window.I18n && window.I18n.language) || '',
  };
}

(function () {
  const app = window.TelaApp;
  if (!app) return;
  app.getGallery = getGalleryView;
  app.getRecipes = getRecipeView;
  app.getQueueSummary = getQueueSummary;
  app.features = {
    getGalleryView, sortGalleryItems, getGalleryCounts,
    getHistoryView, getHistoryCounts, getQueueSummary,
    getPromptLibraryView, getPromptLibraryCounts, savePromptToLibrary, promotePromptFromTemp,
    detectVideoCuts, pickCutDetectVideo, getCutDetectCandidates,
    getImportSlotsForTask, getDefaultImportTarget, pickTaskMedia,
    cancelQueueTasks, retryQueueTasks, exportShotsJson,
    getRecipeView, getModelSummary, getHardwareSummary, getFeatureCounts,
    getThemeState, getLanguageOptions,
    getWorkbenchAssetOverview, getWorkbenchAssetRefsView, getWorkbenchModelsView,
    addWorkbenchAssetRef, updateWorkbenchAssetRef, removeWorkbenchAssetRef,
    applyWorkbenchAssetRefToStoryboard, applyWorkbenchAssetRefToTarget,
    openAssetPicker, confirmAssetPick, toggleAssetPickItem,
    usePromptLibraryEntry,
  };
})();

