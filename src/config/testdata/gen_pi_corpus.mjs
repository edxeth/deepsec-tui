// Generates pi_corpus.json: expected results taken from the installed Pi
// (minimatch and resolveModelScopeFromModels), for src/config/tests.rs.
// Run: node src/config/testdata/gen_pi_corpus.mjs > src/config/testdata/pi_corpus.json
// Synthetic model list only; no Pi config, credentials or network are used.
const PI = process.env.CORPUS_PI_PACKAGE ||
  '/home/devkit/.bun/install/global/node_modules/@earendil-works/pi-coding-agent';
const { resolveModelScopeFromModels } = await import(PI + '/dist/core/model-resolver.js');
const { minimatch } = await import(PI + '/../../minimatch/dist/esm/index.js');

const models = [
  ['anthropic', 'claude-opus-5', 'Claude Opus 5'],
  ['anthropic', 'claude-sonnet-4-5', 'Claude Sonnet 4.5'],
  ['anthropic', 'claude-sonnet-4-5-20250929', 'Claude Sonnet 4.5 (dated)'],
  ['anthropic', 'claude-haiku-latest', null],
  ['openrouter', 'moonshotai/kimi-k2', 'Kimi K2'],
  ['openrouter', 'anthropic/claude-opus-5', 'Claude Opus 5 (OR)'],
  ['openrouter', 'openrouter/free', null],
  ['zai', 'glm-5.2', 'GLM-5.2'],
  ['zai', 'glm-5.3', 'GLM 5.3 Turbo'],
  ['zai', 'GLM-Air', null],
  ['p', 'a/b', null],
  ['p', 'bracketed[1m]', null],
  ['p', 'plain', null],
  ['p', '.hidden', null],
  ['p', 'star*id', null],
  ['p', 'q?mark', null],
  ['p', 'needle-model', 'Needle'],
  ['p', 'x-9', null],
  ['p', 'x-10', null],
  ['p', 'A_b', null],
  ['gw/x', 'm1', null],
  ['dup1', 'shared', null],
  ['dup2', 'shared', null],
  ['dup2', 'Shared-Two', null],
  // A fuzzy tie decided by localeCompare on a non-ASCII letter (review F11).
  ['p', 'model-z', null],
  ['p', 'model-é', null],
  ['q', 'model-Ä', null],
  ['q', 'model-b', null],
].map(([provider, id, name]) => ({ provider, id, name: name ?? undefined }));

const paths = [...new Set(models.flatMap(m => [m.provider + '/' + m.id, m.id]).concat([
  '', '.', '..', '.a', 'a/.b', 'a//b', 'a/', '/a', 'A', 'a', 'ab', 'abc', 'a.b', 'a-b', 'x/y/z', 'glm-5.2:high',
]))];

let seed = 0x5eed1234;
const rand = () => { seed |= 0; seed = (seed + 0x6d2b79f5) | 0; let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
const tokens = ['*', '?', '[a-c]', '[!a]', '[^g]', '[[:alpha:]]', '[A-Z]', '**', '/', '{a,b}', '{glm,claude}', '{1..3}',
  '+(a|b)', '@(glm|claude)', '!(x)', '*(5|-)', '?(z)', 'a', 'b', 'glm', 'claude', 'GLM', '5', '-', '.', ':high', ':bad',
  '\\*', '\\[', 'p/', 'zai/', 'openrouter/', '#', '!', 'opus', '[1m]', 'kimi', 'shared', 'm1', 'gw/x/', '[', ']', '(', '|', ')'];
const handwritten = [
  'p/*', '*', '**', '*/*', '**/*', 'p/**', 'bracketed[1m]', 'p/bracketed[1m]', 'needle', 'p/*:wrong', 'p/*:high',
  'zai/*:high', 'glm-5.2:max', 'glm-5.2:notalevel', 'anthropic/CLAUDE-OPUS-5', 'claude-opus-5', 'shared', 'dup1/shared',
  'shared*', 'sonnet', 'claude-sonnet', 'opus', 'kimi', 'openrouter/kimi', 'openrouter/free', 'free', 'gw/x/m1', 'm1',
  '*sonnet*', '*/claude*', 'openrouter/*', 'openrouter/**', 'openrouter/*/*', '.hidden', 'p/.hidden', 'p/.*', '.*', '*hidden',
  'star*id', 'p/star*id', 'q?mark', 'q?ma*', '!p/*', '!!p/*', '#comment', '', ' glm-5.2 ', 'GLM 5.3', 'turbo', 'x-', 'x-*',
  'glm-{5.2,5.3}', 'glm-5.{1..3}', '{zai,p}/*', '@(zai|p)/*', 'zai/!(glm-5.2)', 'zai/+(glm|-|5|.|2)', 'p/[[:alpha:]]*',
  'p/[!a-z]*', 'p/[a-', 'p/a\\/b', 'p\\/a', 'a/../zai/*', 'zai/./glm*', 'ZAI/GLM-*', 'p/x-[0-9]', 'p/x-?', 'p/x-??',
  'anthropic/claude-sonnet-4-5:high', 'claude-sonnet-4-5:low', 'dup2/', 'dup2/sh', 'Shared', 'two', 'claude:high', ':high',
  'glm-5.2:', 'zai/glm-5.2:max:high', 'zai/glm-5.2:high:max',
  'model-', 'p/model-', 'q/model-', 'model-:high',
];
const random = [];
for (let n = 0; n < 900; n++) {
  const k = 1 + Math.floor(rand() * 4);
  let p = '';
  for (let i = 0; i < k; i++) p += tokens[Math.floor(rand() * tokens.length)];
  random.push(p);
}
const patterns = [...new Set([...handwritten, ...random])];

const globs = patterns.map(pattern => [pattern, paths.map(path => minimatch(path, pattern, { nocase: true }) ? '1' : '0').join('')]);
const fmt = r => ({
  models: r.scopedModels.map(s => s.model.provider + '/' + s.model.id + (s.thinkingLevel ? ':' + s.thinkingLevel : '')),
  diagnostics: r.diagnostics.map(d => d.code + ' ' + d.message),
});
const scopes = patterns.map(p => [[p], fmt(resolveModelScopeFromModels([p], models))]);
for (const list of [['p/*', 'zai/*:high', 'p/plain'], ['shared', 'glm*'], ['nomatch', 'glm-5.3:max'], ['*opus*', 'claude-opus-5:high']]) {
  scopes.push([list, fmt(resolveModelScopeFromModels(list, models))]);
}
// localeCompare as Pi calls it (default locale of this process), for
// collation.rs: [a, b, sign of a.localeCompare(b)].
const alphabet = [...'aAbzZ09-_.:/ ', ...'éèÉêëàÄåæÆßøçñœŁłđőžǅẞỳ', ...'þıΩ中\u0301'];
const collation = [];
for (let n = 0; n < 3000; n++) {
  const word = () => { let s = ''; const k = 1 + Math.floor(rand() * 4);
    for (let i = 0; i < k; i++) s += alphabet[Math.floor(rand() * alphabet.length)]; return s; };
  const a = word(); const b = rand() < 0.3 ? a.slice(0, -1) + word().slice(0, 1) : word();
  collation.push([a, b, Math.sign(a.localeCompare(b))]);
}
const locale = Intl.DateTimeFormat().resolvedOptions().locale;
console.log(JSON.stringify({ models: models.map(m => [m.provider, m.id, m.name ?? null]), paths, globs, scopes, locale, collation }));
