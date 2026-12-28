// Offline contract test for the real browser API client, Axum router and Next rewrites.
// Run from the frontend directory after npm ci with node scripts/test-api.cjs.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');
const read = file => fs.readFileSync(path.join(__dirname, file), 'utf8');

function serverRoutes() {
  const routes = [];
  const main = read('../../src/main.rs').replaceAll('axum::routing::', '');
  const route = /\.route\(\s*"([^"]+)"\s*,\s*((?:(?:get|post|put|delete|patch)\([\w:]+\)[.\s]*)+),?\s*\)/g;
  for (const [, url, handlers] of main.matchAll(route)) {
    const regex = new RegExp('^' + url.replace(/:\w+/g, '[^/]+').replace(/\*\w+/g, '.+') + '$');
    for (const [, method, handler] of handlers.matchAll(/(get|post|put|delete|patch)\(([\w:]+)\)/g)) {
      routes.push({ regex, url, method: method.toUpperCase(), handler });
    }
  }
  return routes;
}

const calls = [];
const replies = [];
const scope = {
  exports: {}, URLSearchParams, window: { location: { pathname: '/feed' } },
  document: { documentElement: { lang: 'en' } },
  localStorage: { getItem: () => 'fixture', setItem() {}, removeItem() {} },
  setTimeout: fn => fn(),
  fetch: async (url, args) => {
    calls.push({ url, ...args });
    return new Response(JSON.stringify(replies.shift() || {}));
  },
};
const output = ts.transpileModule(read('../src/lib/api.ts'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 },
});
vm.runInNewContext(output.outputText, scope);
const { api } = scope.exports;

async function main() {
  const routes = serverRoutes();
  const rewrites = await require('../next.config.js').rewrites();
  const coverage = new Set();
  const examples = {
    releaseDetails: ['rel_43'], republishReview: ['review_43'], pipelineJobs: [12, 56],
    usage: ['days=7&purpose=system'], jobs: ['q=demo&state=uncertain'],
    repoMrs: [12, 2, true], indexRepo: [12,true],
    releases: [12, 'staging'], saveModels: [0, {}, 'en', {12: 'zh'}],
    modelList: ['review', 'auto'], probeModel: ['review', {model: 'test'}],
    triggerReview: [12, 9], triggerHeal: [12, 10], startCanary: ['a', 'dev', 20],
    gitlabOAuthStart: ['http://localhost/login'], memorySearch: [{query:'example',gitlab_project_id:12}],
  };
  for (const [name, fn] of Object.entries(api)) {
    calls.length = 0;
    await fn(...(examples[name] || [12, 'example', 30]));
    assert.equal(calls.length, 1, name + ' must send one request');
    const [{url, method, headers, body}] = calls;
    const {pathname, searchParams} = new URL(url, 'http://localhost');
    assert.ok(rewrites.some(({source}) => pathname.startsWith(source.split(':')[0])), 'No rewrite for '+url);
    const matches = routes.filter(r => r.regex.test(pathname)).sort((a,b) => b.url.length - a.url.length);
    const exact = matches.filter(r => r.url === pathname);
    const route = (exact.length ? exact : matches).find(r => method === r.method);
    assert.ok(route, 'Unmatched '+name+' '+method+' '+pathname);
    coverage.add(method + ' ' + route.url);
    assert.equal(headers['X-Shipwright-Language'], 'en', name);
    assert.equal(headers.Authorization, 'Bearer fixture', name);
    if (name === 'triggerReview') assert.deepEqual(JSON.parse(body), {gitlab_project_id:12, mr_iid:9, post_to_gitlab:true, async_mode:true});
    if (name === 'triggerHeal') assert.deepEqual(JSON.parse(body), {gitlab_project_id:12, pipeline_id:10, async_mode:true});
    if (name === 'startCanary') assert.deepEqual(JSON.parse(body), {git_ref:'dev', weight_pct:20});
    if (name === 'saveModels') assert.deepEqual(JSON.parse(body), {revision:0, overrides:{}, automatic_language:'en', repo_languages:{12:'zh'}});
    const exactCalls = {
      releaseDetails: 'GET /api/v2/releases/rel_43',
      releaseSummary: 'GET /api/v2/releases?view=summary',
      releaseHistory: 'GET /api/v2/releases?view=history',
      republishReview: 'POST /api/v2/reviews/review_43/republish',
      indexRepo: 'POST /api/v2/repos/12/index?force=true',
      repoMrs: 'GET /api/v2/repos/12/mrs?page=2&state=all',
      pipelineJobs: 'GET /api/v2/repos/12/pipelines/56/jobs',
      jobs: 'GET /api/v3/jobs?q=demo&state=uncertain',
      usage: 'GET /api/v3/usage?days=7&purpose=system',
    };
    if (exactCalls[name]) assert.equal(method+' '+url, exactCalls[name], name);
    if (name === 'releases') {
      assert.equal(searchParams.get('gitlab_project_id'), '12');
      assert.equal(searchParams.get('environment'), 'staging');
    }
    if (name === 'modelList') assert.equal(searchParams.get('protocol'),'auto');
  }
  scope.document.documentElement.lang = 'zh-CN';
  replies.push({poll:true,job_id:'abc'}, {state:'running'}, {state:'succeeded',result:{status:'healthy'}});
  assert.equal((await api.createRelease({})).status, 'healthy');
  assert.equal(calls.at(-1).url, '/api/v3/jobs/abc');
  assert.equal(calls.at(-1).headers['X-Shipwright-Language'], 'zh');
  for (const state of ['failed', 'uncertain']) {
    replies.push({poll:true,job_id:'xyz'}, {state, error:'failed'});
    await assert.rejects(api.approveRelease('a'));
  }
  console.log(Object.keys(api).length+' API methods matched '+coverage.size+' Axum method/path pairs and Next rewrites. Job polling passed.');
}
main().catch(err => { console.error(err); process.exitCode = 1; });
