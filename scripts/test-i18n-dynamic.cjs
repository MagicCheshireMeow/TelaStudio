'use strict';
// 回归测试：i18n 运行时模板插值、动态消息翻译、引擎状态/安装文案与路径保护（纯 Node，无外部依赖）。
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const assert = require('assert');

const root = path.resolve(__dirname, '..');
const staticDir = path.join(root, 'studio', 'static');
const dicts = {};
for (const locale of ['zh-CN', 'en', 'zh-TW']) {
  dicts[locale] = JSON.parse(fs.readFileSync(path.join(staticDir, 'locales', `${locale}.json`), 'utf8'));
}

let checks = 0;
function eq(actual, expected, label) { assert.strictEqual(actual, expected, label); checks += 1; }
function ok(cond, label) { assert.ok(cond, label); checks += 1; }

function makeContext() {
  const body = { nodeType: 1, tagName: 'BODY', closest() { return null; }, hasAttribute() { return false; }, childNodes: [] };
  const ctx = {
    console: { log() {}, error() {}, warn() {} },
    navigator: { language: 'zh-CN' },
    localStorage: { getItem() { return null; }, setItem() {} },
    document: { body, addEventListener() {}, getElementById() { return null; }, documentElement: {} },
    MutationObserver: class { observe() {} disconnect() {} },
    fetch: async (url) => {
      const m = /locales\/([^/]+)\.json/.exec(url);
      return { ok: true, json: async () => dicts[m[1]] };
    },
    setTimeout, Promise, Object, String, RegExp, Map, Set, encodeURIComponent, decodeURIComponent,
  };
  ctx.window = ctx;
  ctx.globalThis = ctx;
  vm.runInNewContext(fs.readFileSync(path.join(staticDir, 'i18n.js'), 'utf8'), ctx);
  return ctx;
}

(async () => {
  const keys = Object.keys(dicts['zh-CN']).sort();
  for (const locale of ['en', 'zh-TW']) {
    assert.deepStrictEqual(Object.keys(dicts[locale]).sort(), keys, `${locale} key 集合应与 zh-CN 一致`);
  }
  const placeholderValues = Object.values(dicts.en).filter(v => /^ui text\s/i.test(String(v).trim()));
  eq(placeholderValues.length, 0, 'en 字典不得残留 UI text 占位翻译');

  const ctx = makeContext();
  await ctx.I18n.ready;

  // 英文：动态占位模板 key 必须匹配运行时插值文本，不能退回中英混排。
  await ctx.I18n.setLanguage('en');
  const enCases = [
    ['第 3 镜', 'Shot 3'],
    ['选择已编译 RefMod (2)...', 'Select compiled RefMod (2)...'],
    ['选择已编译 RefMod (12)...', 'Select compiled RefMod (12)...'],
    ['正在上传（42%）', 'Uploading (42%)'],
    ['已识别 4 个切点', 'Detected 4 cuts'],
    ['确定一键清空全部已保存提示词？共 5 条，无法恢复。', 'Clear all saved prompts? 5 items will be permanently removed.'],
    ['确定一键清空全部临时提示词？共 3 条，无法恢复。', 'Clear all temporary prompts? 3 items will be permanently removed.'],
    ['确定一键清空全部提示词（已保存与临时）？共 7 条，无法恢复。', 'Clear all prompts (saved and temporary)? 7 items will be permanently removed.'],
    ['正在提取第 2 镜尾帧...', 'Extracting last frame of shot 2...'],
    ['已提取第 2 镜尾帧并设为第 3 镜首帧', 'Extracted the last frame of shot 2 and set it as the first frame of shot 3'],
    ['请先填写第 3 镜的提示词或上传首尾帧', 'Enter a prompt or upload first/last frames for shot 3 first'],
    ['语言包 ja 不可用，已回退简体中文', 'Language pack ja is unavailable; falling back to Simplified Chinese.'],
    ['开启局部精修 (--facefix) 请同时上传黑白遮罩 (--mask)', 'FaceFix (--facefix) is enabled; upload a black-and-white mask (--mask) as well'],
    ['⛔ 未找到 Tela 引擎，请先在模型库配置 tela/bin/tela.exe', '⛔ Tela engine not found — configure tela/bin/tela.exe in Model Library first'],
    ['未检测到 Tela 引擎（tela/bin/tela.exe）；最新版本 v0.6.3，推荐下载 cu128（tela-windows-x86_64-cu128.zip）。', 'Tela engine not detected (tela/bin/tela.exe); latest version v0.6.3, recommended download cu128 (tela-windows-x86_64-cu128.zip).'],
    ['nvidia-smi 不可用 → 默认 cu128 回退（tela-windows-x86_64-cu128.zip）', 'nvidia-smi unavailable → defaulting to cu128 fallback (tela-windows-x86_64-cu128.zip)'],
    ['未检测到 NVIDIA 显卡，将按上游默认规则选择 cu128 预编译包。', 'No NVIDIA GPU detected; following upstream defaults, the cu128 prebuilt package will be used.'],
    ['检测到 NVIDIA GeForce RTX 5060（sm_120），驱动 CUDA 12.8 < 13 → 推荐 cu128', 'Detected NVIDIA GeForce RTX 5060 (sm_120), driver CUDA 12.8 < 13 → recommend cu128'],
    ['正在下载 tela v0.6.3（1.2 MB / 20.0 MB · 6.0% · 镜像）', 'Downloading tela v0.6.3 (1.2 MB / 20.0 MB · 6.0% · Mirror)'],
    ['正在下载 tela v0.6.3（cu128 · 线路：镜像）…', 'Downloading tela v0.6.3 (cu128 · source: Mirror)…'],
    ['已安装 Tela 引擎 v0.6.3（cu128）', 'Tela engine v0.6.3 (cu128) installed'],
    ['确定删除选中的 3 条提示词？已保存项将从磁盘移除，无法恢复。', 'Delete the 3 selected prompts? Saved items will be removed from disk; this cannot be undone.'],
    ['确定删除选中的 3 个作品？删除后文件将从磁盘移除，无法恢复。', 'Delete the 3 selected creations? Their files will be removed from disk; this cannot be undone.'],
    ['确定一键清空全部 5 个作品？将删除输出目录中的作品文件与元数据，无法恢复。', 'Clear all 5 creations? Their files and metadata in the output folder will be deleted; this cannot be undone.'],
    ['确定删除所选 4 条历史记录？', 'Delete the 4 selected history entries?'],
    ['⛔ 超分任务缺少输入图片/视频', '⛔ Upscale task is missing an input image/video'],
    ['⛔ 未检测到所选超分模型权重，请先在「模型库」下载配套超分包。', '⛔ Selected upscale model weights not found; download the matching upscale package in Model Library first.'],
    ['TAEH3 实时多帧预览解码器 (INT8 · 9.9MB)', 'TAEH3 Real-Time Multi-Frame Preview Decoder (INT8 · 9.9MB)'],
    ['FL2VA 未剪枝原版底座 (INT8 ConvRot · 仅本地识别)', 'FL2VA Unpruned Original Checkpoint (INT8 ConvRot · Local Detection Only)'],
  ];
  for (const [src, expected] of enCases) eq(ctx.I18n.text(src), expected, `en 动态翻译不匹配: ${src}`);

  // 就绪条多条原因拼接后也必须逐条翻译（不能残留中文或丢失分隔空格）。
  eq(ctx.I18n.text('未找到 Tela 引擎，请先在模型库配置 tela/bin/tela.exe；请先配置模型目录'),
    'Tela engine not found — configure tela/bin/tela.exe in Model Library first; Set a model folder first.',
    '多原因就绪条拼接翻译');

  // 路径/文件名保护：文件名中的中文与扩展名必须原样保留，同时句子前缀正常翻译。
  eq(ctx.I18n.text('开始本机压制：out.mp4'), 'Quantize: out.mp4', '路径保护句');
  eq(ctx.I18n.text('测试模型.mp4'), '测试模型.mp4', '纯文件名保护');
  eq(ctx.I18n.text('C:/Users/测试/输出.webm'), 'C:/Users/测试/输出.webm', '绝对路径保护');
  eq(ctx.I18n.text('第 3 镜'), 'Shot 3', '重复断言');

  // I18n.protect() 载荷本身带媒体扩展名时不得被路径保护正则破坏。
  const protectedWork = ctx.I18n.text('确定删除作品 ' + ctx.I18n.protect('demo.mp4') + '？');
  eq(protectedWork, 'Delete creation demo.mp4?', 'protect + 媒体扩展名模板');
  ok(!/[\ue000-\ue005]/.test(protectedWork), 'protect 模板不得泄漏占位 token');
  const protectedRefmod = ctx.I18n.text('确定从磁盘永久删除 RefMod 模块「' + ctx.I18n.protect('my-refmod') + '」？删除后需要重新编译才可使用。');
  eq(protectedRefmod, 'Permanently delete RefMod module "my-refmod" from disk? It must be recompiled before use.', 'RefMod protect 模板');
  ok(!/[\ue000-\ue005]/.test(protectedRefmod), 'RefMod 模板不得泄漏占位 token');

  // "关闭" 作为状态值是 Off；弹窗关闭按钮必须走 action.close 键（Close），避免出现 Off 按钮。
  eq(ctx.I18n.text('关闭'), 'Off', '关闭状态翻译');
  eq(ctx.I18n.t('action.close'), 'Close', 'action.close 键');

  // 繁中：同一批动态文本不得残留简体。
  await ctx.I18n.setLanguage('zh-TW');
  const twCases = [
    ['第 3 镜', '第 3 鏡'],
    ['选择已编译 RefMod (2)...', '選擇已編譯 RefMod (2)...'],
    ['已提取第 2 镜尾帧并设为第 3 镜首帧', '已擷取第 2 鏡尾幀並設為第 3 鏡首幀'],
    ['正在提取第 2 镜尾帧...', '正在擷取第 2 鏡尾幀...'],
    ['请先填写第 3 镜的提示词或上传首尾帧', '請先填寫第 3 鏡的提示詞或上傳首尾幀'],
    ['确定一键清空全部已保存提示词？共 5 条，无法恢复。', '確定一鍵清空全部已儲存提示詞？共 5 條，無法復原。'],
    ['⛔ 未找到 Tela 引擎，请先在模型库配置 tela/bin/tela.exe', '⛔ 找不到 Tela 引擎，請先在模型庫設定 tela/bin/tela.exe'],
    ['超分任务缺少输入图片/视频', '超分任務缺少輸入圖片/影片'],
    ['TAEH3 实时多帧预览解码器 (INT8 · 9.9MB)', 'TAEH3 即時多幀預覽解碼器 (INT8 · 9.9MB)'],
    ['未检测到 Tela 引擎（tela/bin/tela.exe）；最新版本 v0.6.3，推荐下载 cu128（tela-windows-x86_64-cu128.zip）。', '未偵測到 Tela 引擎（tela/bin/tela.exe）；最新版本 v0.6.3，推薦下載 cu128（tela-windows-x86_64-cu128.zip）。'],
    ['正在下载 tela v0.6.3（cu128 · 线路：镜像）…', '正在下載 tela v0.6.3（cu128 · 線路：鏡像）…'],
    ['确定删除选中的 3 个作品？删除后文件将从磁盘移除，无法恢复。', '確定刪除選取的 3 個作品？刪除後檔案將從磁碟移除，無法復原。'],
    ['确定删除作品 ' + ctx.I18n.protect('demo.mp4') + '？', '確定刪除作品 demo.mp4？'],
  ];
  for (const [src, expected] of twCases) eq(ctx.I18n.text(src), expected, `繁中动态翻译不匹配: ${src}`);
  eq(ctx.I18n.t('action.close'), '關閉', '繁中 action.close 键');
  eq(ctx.I18n.t('镜像'), '鏡像', '繁中镜像用词');

  // 模型库在线清单与模型源相关键：三语按 key 直接取值，英文/繁中不得回落中文。
  const zhCatalog = dicts['zh-CN'];
  const enCatalog = dicts['en'];
  const twCatalog = dicts['zh-TW'];
  eq(zhCatalog['model_catalog.title'], '在线模型', 'zh-CN model_catalog.title');
  eq(enCatalog['model_catalog.title'], 'Online Models', 'en model_catalog.title');
  eq(enCatalog['model_catalog.refresh'], 'Refresh Catalog', 'en model_catalog.refresh');
  eq(enCatalog['model_catalog.current'], 'Current catalog: ', 'en model_catalog.current');
  eq(enCatalog['model_catalog.count_suffix'], ' items', 'en model_catalog.count_suffix');
  eq(enCatalog['model_catalog.updated'], 'Model catalog updated: ', 'en model_catalog.updated');
  eq(enCatalog['model_catalog.refresh_failed'], 'Online catalog refresh failed; keeping the current catalog: ', 'en model_catalog.refresh_failed');
  eq(twCatalog['model_catalog.title'], '線上模型', 'zh-TW model_catalog.title');
  eq(twCatalog['model_catalog.refresh'], '重新整理清單', 'zh-TW model_catalog.refresh');
  eq(twCatalog['model_catalog.current'], '目前清單：', 'zh-TW model_catalog.current');
  eq(twCatalog['model_catalog.count_suffix'], ' 項', 'zh-TW model_catalog.count_suffix');
  eq(twCatalog['model_catalog.updated'], '模型清單已更新：', 'zh-TW model_catalog.updated');
  eq(twCatalog['model_catalog.embedded_fallback'], '線上拉取失敗，目前使用內建備援清單', 'zh-TW model_catalog.embedded_fallback');

  // 关于界面：简洁描述 + GitHub / CNB 反馈链接文案，移除邮箱反馈旧键。
  eq(zhCatalog['about.projectDesc'], '基于Tauri 2+rust实现的Tela引擎GUI', 'zh-CN about.projectDesc');
  eq(enCatalog['about.projectDesc'], 'Tela engine GUI built with Tauri 2 + Rust', 'en about.projectDesc');
  eq(twCatalog['about.projectDesc'], '基於 Tauri 2+rust 實作的 Tela 引擎 GUI', 'zh-TW about.projectDesc');
  eq(zhCatalog['about.feedback'], '反馈和建议：', 'zh-CN about.feedback');
  eq(enCatalog['about.feedback'], 'Feedback & suggestions:', 'en about.feedback');
  eq(twCatalog['about.feedback'], '反饋和建議：', 'zh-TW about.feedback');
  ok(!Object.prototype.hasOwnProperty.call(zhCatalog, '反馈和建议请发邮件'), 'about 邮箱反馈旧键已移除');

  console.log(`i18n dynamic tests passed: ${checks} checks`);
})().catch((err) => { console.error(err); process.exit(1); });