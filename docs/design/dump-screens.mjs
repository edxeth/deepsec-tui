// Renders every prototype screen to plain text, from the same code the prototype runs,
// and checks the clip rule of DESIGN.md §4 on every state at every size.
// Usage: node docs/design/dump-screens.mjs   (writes docs/design/screens/*.txt; exits 1 on a clip fault)
//        node docs/design/dump-screens.mjs --check   (checks only, writes nothing)
import { readFileSync, writeFileSync, mkdirSync, readdirSync, unlinkSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(join(here, 'prototype.html'), 'utf8');
const core = html.slice(html.indexOf('/*CORE-START*/'), html.indexOf('/*CORE-END*/'));
const api = new Function(core + '\nreturn {SCEN, scenario, draw, snapshot, clips:function(){ return CLIPS; }, setSize:function(w,h){S.w=w;S.h=h;}, setAscii:function(a){S.ascii=a;}, state:function(){return S;}};')();
const checkOnly = process.argv.includes('--check');
const out = join(here, 'screens'); mkdirSync(out, { recursive: true });
if (!checkOnly) for (const f of readdirSync(out)) if (f.endsWith('.txt')) unlinkSync(join(out, f));

const faults = [];
let renders = 0;
function render(i, w, h, ascii) {
  api.scenario(i); api.setSize(w, h); api.setAscii(!!ascii); api.scenario(i);
  const clips = api.clips(); clips.length = 0;
  const g = api.draw();
  const text = api.snapshot(g);
  renders++;
  const name = api.SCEN[i][0] + ' ' + w + 'x' + h + (ascii ? ' ascii' : '');
  for (const c of clips) faults.push(name + ': ' + c.kind + ' at ' + c.x + ',' + c.y + ' "' + c.text.slice(0, 50) + '"');
  text.split('\n').forEach((l, y) => { if ([...l].length > w) faults.push(name + ': line ' + y + ' is ' + [...l].length + ' cells wide'); });
  return text;
}
const files = [];
const sizes = [[120, 36], [100, 30], [80, 24]];
for (let i = 0; i < api.SCEN.length; i++) for (const [w, h] of sizes) files.push([api.SCEN[i][0] + '.' + w + 'x' + h + '.txt', render(i, w, h)]);
files.push(['33-too-small.79x23.txt', render(0, 79, 23)]);
const fi = api.SCEN.findIndex(s => s[0] === '22-findings');
files.push(['36-findings-ascii.120x36.txt', render(fi, 120, 36, true)]);
// check-only sizes: very wide, ASCII at the minimum, odd sizes on both sides of the breakpoint
for (let i = 0; i < api.SCEN.length; i++) for (const [w, h, a] of [[200, 50], [80, 24, true], [119, 30], [121, 30], [160, 40]]) render(i, w, h, a);
if (!checkOnly) for (const [n, t] of files) writeFileSync(join(out, n), t);
console.log((checkOnly ? 'checked ' : 'wrote ' + files.length + ' screens, checked ') + renders + ' renders: ' + faults.length + ' clip faults');
if (faults.length) { console.log(faults.join('\n')); process.exit(1); }
