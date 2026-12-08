"""写信框脚本测试的对比：每个截图步骤，Blitz 与 Chromium 的画面相似度和块结构（类型 + 文字）是否一致。

运行：python3 tools/compare_script.py（先跑 composer-script 和 baseline/composer-script.mjs）
输出：out/script/compare.json，以及每步的 diff.png。
"""
import json, os, sys
sys.path.insert(0, os.path.dirname(__file__))
from compare import load_pair, ssim, pixel_match, diff_image

root = os.path.join(os.path.dirname(__file__), '..')
d = os.path.join(root, 'out/script')
rust = json.load(open(os.path.join(d, 'blitz.json')))
chrome = json.load(open(os.path.join(d, 'chromium.json')))
rows = []
for name in sorted(chrome['shots']):
    a, b = load_pair(os.path.join(d, name, 'chromium.png'), os.path.join(d, name, 'blitz.png'))
    diff_image(a, b, os.path.join(d, name, 'diff.png'))
    rb = rust['shots'][name]['blocks']
    cb = chrome['shots'][name]['blocks']
    norm = lambda bs: [(x['tag'], x['text'].replace(' ', ' ').replace('​', '')) for x in bs]
    same = norm(rb) == norm(cb)
    diffs = []
    if not same:
        for i in range(max(len(rb), len(cb))):
            x = norm(rb)[i] if i < len(rb) else None
            y = norm(cb)[i] if i < len(cb) else None
            if x != y:
                diffs.append({'index': i, 'blitz': x, 'chromium': y})
    rows.append({'step': name, 'ssim': round(ssim(a, b), 4), 'pixel_match': round(pixel_match(a, b), 4),
                 'structure_same': same, 'structure_diffs': diffs})
    print(f"{name:28s} ssim {rows[-1]['ssim']:.3f}  px {rows[-1]['pixel_match']:.3f}  structure {'same' if same else 'DIFF'}")
    for x in diffs:
        print('    ', x)
json.dump(rows, open(os.path.join(d, 'compare.json'), 'w'), ensure_ascii=False, indent=1)
