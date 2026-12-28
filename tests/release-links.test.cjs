const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { selectRelease, init, latest } = require('../release-links.js');
const prefix = latest.slice(0, -'latest'.length) + 'download/';
const hash = 'a'.repeat(64);
function asset(tag, name, overrides={}) {
  return { name, size: 16175445, state: 'uploaded',
    browser_download_url: prefix + tag + '/' + name, digest: 'sha256:' + hash, ...overrides };
}
function fixture(tag='v1.0.0', desktop='1.0', extension='1.0') {
  return { tag_name: tag, draft: false, prerelease: false, assets: [
    asset(tag,'Peregrine-Falcon-' + desktop + '-windows-x64.zip'),
    asset(tag,'Peregrine-Falcon-Extension-' + extension + '.zip'),
    asset(tag,'SHA256SUMS'), asset(tag,'manifest.json'), asset(tag,'pf-'+'b'.repeat(64)+'.pff')
  ]};
}
function dom() {
  const keys = ['desktop','extension','checksums'];
  const links = Object.fromEntries(keys.map(k => [k, Array.from({length:k === 'desktop' ? 3 : 1},()=>({href:latest}))]));
  const values = { version: {textContent:'最新正式版'}, size:{textContent:'大小见发布页'}, hash:{textContent:'请以对应发行版的 SHA256SUMS 为准'} };
  return {links, values, querySelectorAll(s) {
    const kind = /^\[data-release-download="(\w+)"\]$/.exec(s);
    return kind ? links[kind[1]] : [values[/^\[data-release-(\w+)\]$/.exec(s)[1]]];
  }};
}
test('v1.0.0 resolves shortened desktop and independent extension names', () => {
  const r=selectRelease(fixture());
  assert.match(r.desktop.url,/v1\.0\.0\/Peregrine-Falcon-1\.0-windows-x64\.zip$/);
  assert.equal(r.extension.name,'Peregrine-Falcon-Extension-1.0.zip');
  assert.equal(r.desktop.sha256,hash);
});
test('patch and later release names resolve without hardcoded version',()=>{
  const r=selectRelease(fixture('v2.3.7','2.3.7','1.8.0'));
  assert.match(r.desktop.url,/v2\.3\.7\/Peregrine-Falcon-2\.3\.7-windows-x64\.zip$/);
  assert.match(r.extension.url,/Extension-1\.8\.0\.zip$/);
  assert.match(r.checksums.url,/v2\.3\.7\/SHA256SUMS$/);
});
test('full semver and omitted digest are supported',()=>{
  const f=fixture('v2.1.0','2.1.0','3.4');
  delete f.assets[0].digest;
  assert.equal(selectRelease(f).desktop.sha256,null);
});
test('reject drafts, prereleases, malformed tags and wrong release metadata',()=>{
  for(const f of [{...fixture(),draft:true},{...fixture(),prerelease:true},{...fixture(),tag_name:'../v1.0.0'},null,{tag_name:'v1.0.0'}]) assert.equal(selectRelease(f),null);
});
test('no unsafe redirect, wrong tag, ambiguous file, unuploaded or zero length',()=>{
  for (const change of [
    f=>f.assets[0].browser_download_url='https://evil.invalid/Peregrine.zip',
    f=>f.assets[0].browser_download_url=prefix+'v9.9.9/'+f.assets[0].name,
    f=>f.assets.push(asset(f.tag_name,'Peregrine-Falcon-1.0.0-windows-x64.zip')),
    f=>f.assets[0].state='new',
    f=>f.assets[0].size=0,
    f=>f.assets[0].name='Peregrine-Falcon-0.9-windows-x64.zip'
  ]) { const f=fixture();change(f);assert.equal(selectRelease(f).desktop,null); }
});
test('missing, ambiguous or misnamed extension remains unresolved',()=>{
  const f=fixture();f.assets.push(asset(f.tag_name,'Peregrine-Falcon-Extension-2.0.zip'));
  assert.equal(selectRelease(f).extension,null);
  f.assets=f.assets.filter(a=>!a.name.includes('Extension'));
  assert.equal(selectRelease(f).extension,null);
});
test('all displayed direct links and metadata come from the same release',async()=>{
  const d=dom(), f=fixture('v2.4.1','2.4.1','5.0');
  await init(d,async(url,opts)=>{
    assert.equal(url,'https://api.github.com/repos/arekan556/Peregrine-Falcon/releases/latest');
    assert.equal(opts.credentials,'omit');
    return {ok:true,json:async()=>f};
  });
  for (const link of d.links.desktop) assert.equal(link.href,f.assets[0].browser_download_url);
  assert.equal(d.links.extension[0].href,f.assets[1].browser_download_url);
  assert.equal(d.links.checksums[0].href,f.assets[2].browser_download_url);
  assert.equal(d.values.version.textContent,'v2.4.1 正式版');
  assert.equal(d.values.hash.textContent,hash);
});
test('403/404/429, malformed JSON and unavailable network retain safe fallbacks',async()=>{
  const failures=[403,404,429].map(status=>async()=>({ok:false,status}));
  failures.push(async()=>{throw Error('network');},async()=>({ok:true,json:async()=>{throw Error('bad JSON');}}));
  for (const fetcher of failures) {
    const d=dom();assert.equal(await init(d,fetcher),null);
    assert.deepEqual(Object.values(d.links).flat().map(l=>l.href),Array(5).fill(latest));
    assert.equal(d.values.version.textContent,'最新正式版');
    assert.equal(d.values.hash.textContent,'请以对应发行版的 SHA256SUMS 为准');
  }
});
test('if desktop is missing, no stale version, size or hash shown',async()=>{
  const d=dom(), f=fixture();f.assets.shift();
  await init(d,async()=>({ok:true,json:async()=>f}));
  assert.equal(d.links.desktop[0].href,latest);
  assert.equal(d.links.checksums[0].href,latest);
  assert.equal(d.values.version.textContent,'最新正式版');
});
test('actual HTML fallback contains 3 desktop links and no pinned manual assets/hash',()=>{
  const html=fs.readFileSync(require('node:path').join(__dirname,'../index.html'),'utf8');
  assert.equal((html.match(/data-release-download="desktop"/g)||[]).length,3);
  assert.equal((html.match(/releases\/latest" data-release-download=/g)||[]).length,5);
  assert.doesNotMatch(html,/releases\/download\/v\d|Peregrine-Falcon-Extension-1\.0\.zip|99d57e48/);
  assert.match(html,/script defer src="release-links.js"/);
});
