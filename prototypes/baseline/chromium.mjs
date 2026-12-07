// 基准：用 Chromium（与 Windows 上的 WebView2 同一内核）渲染与应用相同的文档并截图。
// 运行：node baseline/chromium.mjs（先运行 cargo run -p prep）
import { createRequire } from 'node:module';
const { chromium } = createRequire(import.meta.url)('playwright');
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const out = (...p) => { const f = path.join(root, 'out/shots', ...p); fs.mkdirSync(path.dirname(f), { recursive: true }); return f; };
export const EMAIL_WIDTH = 680, EMAIL_VIEWPORT_H = 400;

const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: EMAIL_WIDTH, height: EMAIL_VIEWPORT_H }, deviceScaleFactor: 1, colorScheme: 'light' });
const page = await ctx.newPage();

// 1. 来信正文
for (const name of fs.readdirSync(path.join(root, 'out/docs')).sort()) {
  await page.goto('file://' + path.join(root, 'out/docs', name));
  await page.waitForLoadState('load');
  await page.screenshot({ path: out('email', name.replace('.html', ''), 'chromium.png'), fullPage: true });
  console.log('email', name);
}

// 2. 写信框
const composerPage = fs.readFileSync(path.join(root, 'out/composer-page.html'), 'utf8');
await page.setViewportSize({ width: 672, height: 300 });
const states = JSON.parse(fs.readFileSync(path.join(root, 'corpus/composer/states.json'), 'utf8'));
for (const [state, spec] of Object.entries(states)) {
  await page.setContent(composerPage);
  const ed = page.locator('#ld-composer');
  await page.evaluate(() => { const el = document.getElementById('ld-composer'); el.contentEditable = 'true'; el.focus(); });
  if (spec.kind === 'selection') {
    await page.evaluate((needle) => {
      const el = document.getElementById('ld-composer');
      const w = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      let n; while ((n = w.nextNode())) { const i = n.data.indexOf(needle); if (i >= 0) {
        const r = document.createRange(); r.setStart(n, i); r.setEnd(n, i + needle.length);
        const s = getSelection(); s.removeAllRanges(); s.addRange(r); return; } }
      throw new Error('needle not found');
    }, spec.text);
  } else {
    await page.evaluate((needle) => {
      const el = document.getElementById('ld-composer');
      const w = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      let n; while ((n = w.nextNode())) { const i = n.data.indexOf(needle); if (i >= 0) {
        const r = document.createRange(); r.setStart(n, i + needle.length); r.collapse(true);
        const s = getSelection(); s.removeAllRanges(); s.addRange(r); return; } }
      throw new Error('needle not found');
    }, spec.after);
    const cdp = await ctx.newCDPSession(page);
    // 模拟输入法：插入一段尚未确认的候选文字（带下划线），光标停在其末尾。
    await cdp.send('Input.imeSetComposition', { text: spec.preedit, selectionStart: spec.preedit.length, selectionEnd: spec.preedit.length });
  }
  await page.waitForTimeout(100);
  await page.locator('.stage').screenshot({ path: out('composer', state, 'chromium.png'), caret: 'initial' });
  console.log('composer', state);
}
await browser.close();
