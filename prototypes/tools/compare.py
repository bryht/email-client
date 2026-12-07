"""对比各方案截图与 Chromium 基准，输出 out/scores.json。

两个指标（都是越高越接近基准）：
- SSIM：结构相似度，按 8×8 窗口在灰度图上计算，对轻微的字形差异不敏感，对排版错位敏感。
- 像素一致率：RGB 各通道差都不超过 24 的像素所占比例。
两张图高度不同时，较矮的一张用其底部背景色补齐；高度差本身也会拉低分数（排版不一致）。
运行：python3 tools/compare.py
"""
import json, os, sys
import numpy as np
from PIL import Image

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')
SHOTS = os.path.join(ROOT, 'out', 'shots')


def load_pair(a_path, b_path):
    a = np.asarray(Image.open(a_path).convert('RGB')).astype(np.float64)
    b = np.asarray(Image.open(b_path).convert('RGB')).astype(np.float64)
    w = max(a.shape[1], b.shape[1]); h = max(a.shape[0], b.shape[0])
    def pad(x):
        fill = x[-1, -1]
        out = np.empty((h, w, 3)); out[:] = fill
        out[:x.shape[0], :x.shape[1]] = x
        return out
    return pad(a), pad(b)


def ssim(a, b, win=8):
    ga = a @ [0.299, 0.587, 0.114]; gb = b @ [0.299, 0.587, 0.114]
    h = ga.shape[0] // win * win; w = ga.shape[1] // win * win
    ga = ga[:h, :w].reshape(h // win, win, w // win, win)
    gb = gb[:h, :w].reshape(h // win, win, w // win, win)
    ma = ga.mean(axis=(1, 3)); mb = gb.mean(axis=(1, 3))
    va = ga.var(axis=(1, 3)); vb = gb.var(axis=(1, 3))
    cov = ((ga - ma[:, None, :, None]) * (gb - mb[:, None, :, None])).mean(axis=(1, 3))
    c1 = (0.01 * 255) ** 2; c2 = (0.03 * 255) ** 2
    s = ((2 * ma * mb + c1) * (2 * cov + c2)) / ((ma ** 2 + mb ** 2 + c1) * (va + vb + c2))
    return float(s.mean())


def pixel_match(a, b, tol=24):
    return float((np.abs(a - b).max(axis=2) <= tol).mean())


def diff_image(a, b, out):
    d = np.abs(a - b).max(axis=2)
    base = (a @ [0.299, 0.587, 0.114]) * 0.35 + 165
    img = np.stack([base, base, base], axis=2)
    mask = d > 24
    img[mask] = [220, 40, 40]
    Image.fromarray(img.clip(0, 255).astype(np.uint8)).save(out)


def main():
    scores = {}
    for part in sorted(os.listdir(SHOTS)):
        for case in sorted(os.listdir(os.path.join(SHOTS, part))):
            d = os.path.join(SHOTS, part, case)
            base = os.path.join(d, 'chromium.png')
            if not os.path.exists(base):
                continue
            for f in sorted(os.listdir(d)):
                if f in ('chromium.png',) or f.startswith('diff-') or not f.endswith('.png'):
                    continue
                name = f[:-4]
                a, b = load_pair(base, os.path.join(d, f))
                ha = Image.open(base).height; hb = Image.open(os.path.join(d, f)).height
                diff_image(a, b, os.path.join(d, f'diff-{name}.png'))
                scores.setdefault(part, {}).setdefault(case, {})[name] = {
                    'ssim': round(ssim(a, b), 4),
                    'pixels': round(pixel_match(a, b), 4),
                    'height': hb, 'baseline_height': ha,
                }
    with open(os.path.join(ROOT, 'out', 'scores.json'), 'w') as fp:
        json.dump(scores, fp, indent=1, ensure_ascii=False)
    for part, cases in scores.items():
        print(f'== {part}')
        names = sorted({n for c in cases.values() for n in c})
        print(f'{"case":24}' + ''.join(f'{n:>22}' for n in names))
        for case, r in cases.items():
            print(f'{case:24}' + ''.join(f'{"%.3f / %.1f%%" % (r[n]["ssim"], r[n]["pixels"]*100) if n in r else "-":>22}' for n in names))
        for n in names:
            vals = [c[n] for c in cases.values() if n in c]
            print(f'  {n}: mean SSIM {np.mean([v["ssim"] for v in vals]):.3f}, mean pixel match {np.mean([v["pixels"] for v in vals])*100:.1f}%')

if __name__ == '__main__':
    main()
