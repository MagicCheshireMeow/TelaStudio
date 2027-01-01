/* Presentation-only localization. Never pass configuration or generation inputs here. */
(() => {
  'use strict';
  const storageKey = 'tela.ui.language';
  // 需求 C：只预置三个内置显示名；外挂语言（ja/ko/fr/qa-test/...）由后端 available 列表动态注册。
  const languages = { 'zh-CN': '简体中文', 'zh-TW': '繁體中文', en: 'English' };
  // 需求 C：locale 只作为文件名/路由片段使用，拒绝路径分隔符与空值，避免越界访问。
  const localeCode = /^[A-Za-z0-9][A-Za-z0-9_-]*$/;
  function isLocaleCode(value) {
    return typeof value === 'string' && localeCode.test(value);
  }
  const han = /[\u3400-\u9fff]+/g;
  const attributes = ['title', 'placeholder', 'aria-label', 'alt', 'label'];
  const excluded = 'script,style,[data-i18n-skip],#pCliOut,#hudPre';
  const records = new WeakMap();
  const missing = new Set();
  let language = /^zh-(?:tw|hant)(?:-|$)/i.test(globalThis.navigator?.language || '') ? 'zh-TW' : 'zh-CN';
  let dictionaries = {};
  let messagePatterns = {};
  // 占位模板 key（如「第 {} 镜」「正在上传（{pct}%）」）预编译为捕获正则：
  // 运行时文本会被插值成实际内容，仍需命中词典，避免英文界面退化为中英混排。
  const placeholderPatterns = {};

  let observer;
  const subscribers = new Set();
  // 保护片段改为自包含 token（\ue000u<encodeURIComponent>\ue001），restore 直接解码，不再依赖全局只增不减的 Map；
  // 仅保留一个很小的有界 LRU 缓存减少重复日志行的编码开销（最多 64 条，超限自动淘汰）。
  const protectedCache = new Map();
  const PROTECTED_CACHE_MAX = 64;
  function protect(value) {
    value = String(value ?? '');
    const cached = protectedCache.get(value);
    if (cached !== undefined) {
      protectedCache.delete(value);
      protectedCache.set(value, cached);
      return cached;
    }
    const token = `\ue000u${encodeURIComponent(value)}\ue001`;
    protectedCache.set(value, token);
    if (protectedCache.size > PROTECTED_CACHE_MAX) {
      protectedCache.delete(protectedCache.keys().next().value);
    }
    return token;
  }
  function restore(value) {
    return value.replace(/\ue000u([^\ue001]*)\ue001/g, (token, encoded) => {
      try { return decodeURIComponent(encoded); } catch { return token; }
    });
  }
  try {
    const saved = localStorage.getItem(storageKey);
    // 需求 C：上次选的外挂语言也应恢复；文件缺失时 ready() 会降级回简体。
    if (isLocaleCode(saved)) language = saved;
  } catch { /* Storage may be disabled; switching still works for this session. */ }

  function text(source) {
    if (typeof source !== 'string') return source;
    if (language === 'zh-CN') return restore(source);
    const dictionary = dictionaries[language] || {};
    const trimmed = source.trim();
    if (Object.hasOwn(dictionary, trimmed)) return restore(source.replace(trimmed, dictionary[trimmed]));
    // Stash explicit I18n.protect() tokens first: filename protection below must not split their payload.
    const protectedValues = [];
    source = source.replace(/\ue000u([^\ue001]*)\ue001/g, (whole, encoded) => {
      let decoded = whole;
      try { decoded = decodeURIComponent(encoded); } catch { /* Keep raw token text on malformed payload. */ }
      protectedValues.push(decoded);
      return `\ue004p${protectedValues.length - 1}\ue005`;
    });
    // File paths and filenames are data, even when they contain Chinese UI words.
    const saved = [];
    source = source.replace(/(?:[A-Za-z]:[\\/]|https?:\/\/)[^\s<>"'）)，。：；！？、】》]+|[^\s<>"'\\/:：，。；！？、（）「」『』【】《》]+\.(?:safetensors|gguf|json|png|jpg|jpeg|webp|bmp|gif|tif|tiff|avif|mp4|mov|mkv|webm|avi|m4v|wav|mp3|flac|m4a|ogg)\b/gi,
      value => { saved.push(value); return `\ue002${saved.length - 1}\ue003`; });
    const finish = value => restore(value)
      .replace(/\ue004p(\d+)\ue005/g, (_, i) => protectedValues[Number(i)] ?? '')
      .replace(/\ue002(\d+)\ue003/g, (_, index) => saved[index] ?? '');
    // 先把带占位符的模板 key 匹配到运行时插值文本（如「第 3 镜」→「Shot 3」），再做常规整句/词典替换。
    const templates = placeholderPatterns[language];
    if (templates) {
      for (const tpl of templates) {
        source = source.replace(tpl.re, (...args) => {
          const captures = args.slice(1, 1 + tpl.slots);
          let idx = 0;
          return tpl.value.replace(/\{[A-Za-z0-9_]*\}/g, () => captures[idx++] ?? '');
        });
      }
    }
    // Prefer complete contextual messages, including when surrounded by icons or punctuation.
    const pattern = messagePatterns[language];

    if (language === 'zh-TW') {
      // Keep Chinese punctuation and spacing, and restore protected values verbatim.
      const translated = pattern ? source.replace(pattern, key => dictionary[key] ?? key) : source;
      return finish(translated);
    }
    if (pattern) source = source.replace(pattern, message => dictionary[message]);
    // Technical terms, numbers and model identifiers stay intact between translated clauses.
    return finish(source.replace(han, phrase => {
      if (Object.hasOwn(dictionary, phrase)) return ` ${dictionary[phrase]} `;
      missing.add(phrase);
      return phrase;
    }).replace(/，/g, ', ').replace(/。/g, '. ').replace(/：/g, ': ')
      .replace(/；/g, '; ').replace(/！/g, '!').replace(/？/g, '?')
      .replace(/[（「『]/g, '(').replace(/[）」』]/g, ')')
      .replace(/、/g, ', ').replace(/[^\S\r\n]+/g, ' ')
      .replace(/ +([,.;:!?)])/g, '$1').replace(/([(]) +/g, '$1')
      .replace(/^ | $/g, ''));
  }

  function update(node, key, read, write) {
    const current = read();
    let slots = records.get(node);
    if (!slots) { slots = {}; records.set(node, slots); }
    let entry = slots[key];
    if (!entry || current !== entry.rendered) entry = { source: current };
    entry.rendered = text(entry.source);
    slots[key] = entry;
    if (current !== entry.rendered) write(entry.rendered);
  }

  function visit(root) {
    if (root.nodeType === 3) {
      if (!root.parentElement?.closest(excluded + ',textarea')) {
        const key = root.parentElement?.getAttribute('data-i18n-key');
        if (key) root.nodeValue = dictionaries[language]?.[key] ?? root.nodeValue;
        else update(root, 'text', () => root.nodeValue, v => { root.nodeValue = v; });
      }
      return;
    }
    if (root.nodeType !== 1 || root.closest(excluded)) return;
    for (const attr of attributes) {
      if (root.hasAttribute(attr)) {
        update(root, attr, () => root.getAttribute(attr), v => root.setAttribute(attr, v));
      }
    }
    if (root.tagName !== 'TEXTAREA') for (const child of root.childNodes) visit(child);
    // Template contents are inert and must retain their Chinese source for later cloning.
  }

  function observe() {
    observer.observe(document.body, { subtree: true, childList: true, characterData: true,
      attributes: true, attributeFilter: attributes });
  }

  function refresh() {
    observer?.disconnect();
    visit(document.body);
    document.documentElement.lang = language;
    // Requirement A: keep the language <select> in sync (replaced the old three data-language buttons).
    const select = typeof document.getElementById === 'function' ? document.getElementById('languageSelect') : null;
    if (select) {
      const labelKeys = { 'zh-CN': 'lang.zhCN', 'zh-TW': 'lang.zhTW', en: 'lang.en' };
      for (const option of select.options || []) {
        const key = labelKeys[option.value];
        if (key && dictionaries[language]?.[key]) option.textContent = dictionaries[language][key];
        option.selected = option.value === language;
      }
      select.value = language;
    }
    if (observer) observe();
  }

  // Requirement A: populate the language dropdown from the backend availability scan.
  // `list` = [{locale, label, source}] from GET /api/i18n/available. zh-CN is always present.
  // Returns nothing; keeps I18n.setLanguage() API unchanged.
  function setAvailableLanguages(list) {
    const select = typeof document.getElementById === 'function' ? document.getElementById('languageSelect') : null;
    if (!select) return;
    const entries = Array.isArray(list) && list.length ? list : [
      { locale: 'zh-CN', label: null, source: 'embedded' },
      { locale: 'zh-TW', label: null, source: 'external' },
      { locale: 'en', label: null, source: 'external' },
    ];
    const labels = { 'zh-CN': 'lang.zhCN', 'zh-TW': 'lang.zhTW', en: 'lang.en' };
    select.textContent = '';
    for (const entry of entries) {
      // 需求 C：后端可返回任意 locale，不再用内置三语白名单过滤。
      if (!entry || !isLocaleCode(entry.locale)) continue;
      if (!Object.hasOwn(languages, entry.locale)) {
        languages[entry.locale] = typeof entry.label === 'string' && entry.label.trim()
          ? entry.label : entry.locale;
      }
      const option = document.createElement('option');
      option.value = entry.locale;
      option.setAttribute('data-language', entry.locale);
      option.setAttribute('lang', entry.locale);
      option.setAttribute('data-language-source', entry.source || 'external');
      // 内置三语优先用已翻译的 lang.* key；外挂语言直接用后端给出的 label。
      const key = labels[entry.locale];
      option.textContent = dictionaries[language]?.[key] || languages[entry.locale] || entry.locale;
      select.appendChild(option);
    }
    select.value = language;
  }

  // Requirement A: async load the available-language list via the generic api_json bridge.
  async function loadAvailableLanguages() {
    const invoke = globalThis.__TAURI__?.core?.invoke || globalThis.__TAURI__?.invoke;
    if (typeof invoke !== 'function') return null;
    try {
      const data = await invoke('api_json', {
        path: '/api/i18n/available', method: 'GET', query: {}, body: null, headers: {},
      });
      // Normalize {code:0,data:[...]} envelope; tolerate QA stubs returning {ok:true}.
      if (data && data.code === 0 && Array.isArray(data.data)) return data.data;
      return null;
    } catch (error) { console.error(error); return null; }
  }

  // P0-4：切换语言为异步——language 立即生效（点击即响应），字典按需加载完成后再 refresh。
  // 返回 Promise，调用方可 await；onclick 忽略返回值亦可正常工作（加载完成后自动刷新）。
  async function setLanguage(next) {
    // 需求 C：任意合法 locale 均可切换；后端对缺失/损坏文件返回非 0 code，由下方 catch 降级。
    if (!isLocaleCode(next)) return;
    const target = next;
    language = target; // 立即生效，满足"点击即响应"
    try {
      await ensureLocale(target);
      // 需求 A/C：外挂字典缺失/损坏时 loadDictionary 可能返回空对象，探测后回简体。
      if (target !== 'zh-CN' && (!dictionaries[target] || !Object.keys(dictionaries[target]).length)) {
        throw new Error('external locale unavailable: ' + target);
      }
    } catch (error) {
      // 需求 C 降级：任意外挂语言文件被删/损坏/后端返回非 0 code -> 回简体中文，不白屏。
      console.error('[i18n] 语言包加载失败，已回退简体中文：' + target, error);
      language = 'zh-CN';
      dictionaries[target] = null;
      try { localStorage.setItem(storageKey, language); } catch { /* Session-only fallback. */ }
      try { globalThis.toast?.(`语言包 ${target} 不可用，已回退简体中文`); } catch { /* Toast 不可用时仅保留 console 提示。 */ }
      // 需求 C：删除文件后立刻刷新下拉，失效语言自动消失（后端每次调用都重新扫目录）。
      loadAvailableLanguages().then(list => { if (list) setAvailableLanguages(list); }).catch(() => {});
    }
    try { localStorage.setItem(storageKey, language); } catch { /* Session-only fallback. */ }
    refresh();
    // Presentation-only attribute subscribers (title / aria-label) run after the DOM refresh.
    subscribers.forEach(fn => { try { fn(language); } catch { /* One bad subscriber must not block switching. */ } });
  }

  // Exact dictionary value lookup for attributes that visit() cannot translate.
  function t(key) {
    return dictionaries[language]?.[key] ?? key;
  }
  function onChange(fn) {
    if (typeof fn !== 'function') return () => {};
    subscribers.add(fn);
    return () => subscribers.delete(fn);
  }

  // Read source labels before temporarily replacing a button's label during asynchronous work.
  function sourceText(element) {
    return [...element.childNodes].map(node =>
      records.get(node)?.text?.source ?? node.textContent).join('');
  }
  function taskText(value) {
    return /\[(?:PROMPT UTF-8|CMD|ENV)\]/.test(value || '') ? protect(value) : value;
  }

  // I18N-01：单文件 exe 无 locales/ 实体目录，改走 api_json 通用转发
  // GET /api/i18n/{locale}（后端 include_dir! 内嵌字典）。测试/非 Tauri 环境回落 fetch。
  async function loadDictionary(locale) {
    const invoke = globalThis.__TAURI__?.core?.invoke || globalThis.__TAURI__?.invoke;
    if (typeof invoke === 'function') {
      const data = await invoke('api_json', {
        path: '/api/i18n/' + locale, method: 'GET', query: {}, body: null,
        headers: { 'Accept-Language': locale },
      });
      // 统一响应 {code, data, message}；code!==0 明确错误 -> 抛（触发外挂缺失降级回简体）。
      if (data && typeof data === 'object' && typeof data.code === 'number' && data.code !== 0) {
        throw new Error(data.message || ('locale load failed: ' + locale));
      }
      return (data && typeof data === 'object' && data.code === 0 && data.data) ? data.data : data;
    }
    // 非 Tauri（测试 harness / 静态预览）回落：路径按 locale 动态拼接，任意语言均适用（零回归）。
    const response = await fetch(`./locales/${locale}.json`);
    if (!response.ok) throw new Error(`Could not load ${locale} translations`);
    return response.json();
  }

  // P0-4：只为指定语言构建消息正则（原本三语全量构建是启动阻塞点）。
  function buildPattern(locale) {
    const dict = dictionaries[locale] || {};
    const messages = Object.keys(dict).filter(key => /[\u3400-\u9fff]/.test(key) && /[^\u3400-\u9fff]/.test(key));
    messages.sort((a, b) => b.length - a.length);
    if (messages.length || locale === 'zh-TW') {
      const parts = messages.map(key => key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
      if (locale === 'zh-TW') parts.push('[\\u3400-\\u9fff]+');
      messagePatterns[locale] = new RegExp(parts.join('|'), 'g');
    }
    const templates = Object.keys(dict)
      .filter(key => /[\u3400-\u9fff]/.test(key) && /\{[A-Za-z0-9_]*\}/.test(key))
      .sort((a, b) => b.length - a.length);
    placeholderPatterns[locale] = templates.map(key => {
      let slots = 0;
      const parts = key.split(/(\{[A-Za-z0-9_]*\})/g).map(part => {
        if (/^\{[A-Za-z0-9_]*\}$/.test(part)) { slots += 1; return '([^\\r\\n]+?)'; }
        return part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      });
      return { re: new RegExp(parts.join(''), 'g'), slots, value: String(dict[key] ?? '') };
    });
  }


  // P0-4：按语言懒加载——已加载则跳过，未加载则 fetch 后构建正则；重复调用共享同一 Promise。
  const loading = {};
  function ensureLocale(locale) {
    if (dictionaries[locale]) return Promise.resolve();
    if (loading[locale]) return loading[locale];
    loading[locale] = loadDictionary(locale).then(dict => {
      dictionaries[locale] = dict || {};
      buildPattern(locale);
      return dict;
    }).finally(() => { delete loading[locale]; });
    return loading[locale];
  }

  // P0-4：启动时只加载当前语言 1 份字典即可 ready（其余语言 setLanguage 时按需加载）。
  const ready = ensureLocale(language).catch(error => {
    console.error(error);
    // 失败降级：至少保证 zh-CN 空字典可用（text() 对 zh-CN 直接 restore 原文），不白屏。
    dictionaries['zh-CN'] = dictionaries['zh-CN'] || {};
    language = 'zh-CN';
  });

  window.I18n = { ready, text, protect, taskText, setLanguage, sourceText, refresh, missing, t, onChange,
    setAvailableLanguages, loadAvailableLanguages,
    get language() { return language; } };
  document.addEventListener('DOMContentLoaded', async () => {
    await ready;
    observer = new MutationObserver(changes => {
      observer.disconnect();
      // Only inspect changed subtrees, not the whole application on every log update.
      const roots = new Set();
      for (const change of changes) {
        if (change.type === 'childList') change.addedNodes.forEach(node => roots.add(node));
        else roots.add(change.target);
      }
      roots.forEach(visit);
      observe();
    });
    refresh();
  });
})();
