"""把截图和分数整理成对照报告：out/report/index.html + out/report/shots/。运行：python3 tools/report.py"""
import json, os, shutil

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')
OUT = os.path.join(ROOT, 'out', 'report')
shutil.rmtree(OUT, ignore_errors=True)
shutil.copytree(os.path.join(ROOT, 'out', 'shots'), os.path.join(OUT, 'shots'))
scores = json.load(open(os.path.join(ROOT, 'out', 'scores.json')))
tpl = open(os.path.join(ROOT, 'tools', 'report.html'), encoding='utf-8').read()
open(os.path.join(OUT, 'index.html'), 'w', encoding='utf-8').write(tpl.replace('/*SCORES*/{}', json.dumps(scores, ensure_ascii=False)))
print(OUT)
