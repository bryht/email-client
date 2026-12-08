// 写信框脚本测试的 Chromium 端：与 composer-script（Blitz）执行同一份 corpus/composer/script.json，
// 用真实的 contenteditable + 键盘事件 + CDP 输入法组字，每步截图并记录块结构。
// 运行：node baseline/composer-script.mjs
import { createRequire } from 'node:module';
const { chromium } = createRequire(import.meta.url)('playwright');
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const outDir = path.join(root, 'out/script');
const script = JSON.parse(fs.readFileSync(path.join(root, 'corpus/composer/script.json'), 'utf8'));
const composerPage = fs.readFileSync(path.join(root, 'out/composer-page.html'), 'utf8');

const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 672, height: 820 }, deviceScaleFactor: 1, colorScheme: 'light' });
const page = await ctx.newPage();
await page.setContent(composerPage);
await page.evaluate(() => { const el = document.getElementById('ld-composer'); el.contentEditable = 'true'; el.focus(); });
const cdp = await ctx.newCDPSession(page);

const place = (needle, select) => page.evaluate(([needle, select]) => {
  const el = document.getElementById('ld-composer');
  const w = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  // 跨文字节点查找：拼接全文后换算回节点与偏移
  const nodes = []; let all = ''; let n;
  while ((n = w.nextNode())) { nodes.push([n, all.length]); all += n.data; }
  const i = all.indexOf(needle); if (i < 0) throw new Error('not found: ' + needle);
  // 光标放在文字节点内：选区起点取“包含 k 且 k 不在末尾”的节点，终点 / 光标取“k 不在开头”的节点，
  // 避免落到块与块之间的空白文字节点上。
  const at = (k, preferNext) => { for (const [node, start] of nodes) { const end = start + node.data.length;
    if (preferNext ? (k >= start && k < end) : (k > start && k <= end)) return [node, k - start]; } };
  const r = document.createRange();
  const [sn, so] = at(select ? i : i + needle.length, select); r.setStart(sn, so);
  if (select) { const [en, eo] = at(i + needle.length); r.setEnd(en, eo); } else r.collapse(true);
  const s = getSelection(); s.removeAllRanges(); s.addRange(r);
}, [needle, select]);

const blocks = () => page.evaluate(() => {
  const out = [];
  for (const el of document.getElementById('ld-composer').children) {
    const tag = el.tagName.toLowerCase();
    if (tag === 'ul' || tag === 'ol') { for (const li of el.children) out.push({ tag: tag + '>li', text: li.textContent }); }
    else if (el.querySelector('img') && !el.textContent.trim()) out.push({ tag: 'img', text: '' });
    else out.push({ tag, text: el.textContent });
  }
  return out;
});

const keyName = (s) => (s.ctrl ? 'Control+' : '') + (s.shift ? 'Shift+' : '') + (s.key.length === 1 ? s.key.toUpperCase() : s.key);
const shots = {};
for (const step of script) {
  if (step.shot) {
    await page.waitForTimeout(50);
    const f = path.join(outDir, step.shot, 'chromium.png'); fs.mkdirSync(path.dirname(f), { recursive: true });
    await page.locator('.stage').screenshot({ path: f, caret: 'initial' });
    shots[step.shot] = { blocks: await blocks(), html: await page.evaluate(() => document.getElementById('ld-composer').innerHTML.replace(/base64,[^"]*/g, 'base64,…')) };
    continue;
  }
  switch (step.do) {
    case 'caret_after': await place(step.text, false); break;
    case 'select': await place(step.text, true); break;
    case 'type': await page.keyboard.type(step.text); break;
    case 'preedit': await cdp.send('Input.imeSetComposition', { text: step.text, selectionStart: step.text.length, selectionEnd: step.text.length }); break;
    case 'commit': await cdp.send('Input.insertText', { text: step.text }); break;
    case 'key': await page.keyboard.press(keyName(step)); break;
  }
}
fs.writeFileSync(path.join(outDir, 'chromium.json'), JSON.stringify({ shots }, null, 2));
await browser.close();
console.log('chromium script done:', Object.keys(shots).length, 'shots');
