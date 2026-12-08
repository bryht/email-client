"""把截图和分数整理成对照报告：out/report/index.html + out/report/shots/。运行：python3 tools/report.py"""
import json, os, shutil

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')
OUT = os.path.join(ROOT, 'out', 'report')
shutil.rmtree(OUT, ignore_errors=True)
shutil.copytree(os.path.join(ROOT, 'out', 'shots'), os.path.join(OUT, 'shots'))
scores = json.load(open(os.path.join(ROOT, 'out', 'scores.json')))
# 写信框交互测试（可选：先跑 composer-script、baseline/composer-script.mjs、tools/compare_script.py）
script = {}
sd = os.path.join(ROOT, 'out', 'script')
if os.path.exists(os.path.join(sd, 'compare.json')):
    blitz = json.load(open(os.path.join(sd, 'blitz.json')))
    script = {'steps': json.load(open(os.path.join(sd, 'compare.json'))),
              'latency': blitz['latency_ms'], 'hit': {k: blitz['hit_roundtrip'][k] for k in ('tried', 'ok')},
              'mouse': blitz['mouse'], 'startup_ms': blitz['startup_ms']}
    for name in os.listdir(sd):
        if os.path.isdir(os.path.join(sd, name)):
            shutil.copytree(os.path.join(sd, name), os.path.join(OUT, 'script', name))
    for f in ('ime-1-preedit.png', 'ime-2-commit.png', 'x11-3-keys.png'):
        src = os.path.join(ROOT, 'out', 'live', f)
        if os.path.exists(src):
            os.makedirs(os.path.join(OUT, 'live'), exist_ok=True)
            shutil.copy(src, os.path.join(OUT, 'live', f))
tpl = open(os.path.join(ROOT, 'tools', 'report.html'), encoding='utf-8').read()
open(os.path.join(OUT, 'index.html'), 'w', encoding='utf-8').write(tpl.replace('/*SCORES*/{}', json.dumps(scores, ensure_ascii=False)).replace('/*SCRIPT*/{}', json.dumps(script, ensure_ascii=False)))
print(OUT)
