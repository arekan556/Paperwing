(() => {
  'use strict';
  const $ = s => document.querySelector(s);
  const icon = name => '<svg aria-hidden="true" class="icon"><use href="#i-'+name+'"/></svg>';
  const app = $('#app'), demo = $('#demo'), rows = $('#rows'), layer = $('#overlay'), search = $('#search');
  const meta = {video:['视频','#e6e0ff'], archive:['压缩包','#ffe6bc'],document:['文档','#cde5ff'],program:['软件','#c4f6ed']};
  const initial = [
    ['冰岛 · 极光之夜 4K.mp4','video',4860,.642,38.6],
    ['Blender 4.3.2 Windows x64.zip','archive',952,.369,12.4],
    ['Windows 11 x64.iso','program',6424,.813,23.7],
    ['国家公园旅行指南.pdf','document',24,1,0],
    ['Peregrine-Falcon-1.0-windows-x64.zip','archive',16175445/1048576,1,0]
  ];
  const groups = [['all','全部任务','all'],['running','下载中','down-circle'],['done','已完成','check-circle'],['trash','回收站','trash']];
  const size = mb => mb>0&&mb<1 ? (mb*1024).toFixed(1)+' KB' : mb > 1023 ? (mb/1024).toFixed(2)+' GB' : (mb>=1?mb.toFixed(1):'0')+' MB';
  const speed = v => v > 0 ? v.toFixed(1)+' MB/s' : '0 B/s';
  let touched = false, updateDetails = null, closeMode = '', suspended = false, noticeTimer;
  let tasks = [], filter = 'all', sort = 0, id = 0, limit = 0, showing = false;
  let detail = null, previous = null, clock = 0, samples = [], min = false;
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  function make([name,type,total,fraction,nominal]) {
    return { id:++id, addedAt:Date.now(), protocol:'HTTPS',folder:'下载',name,type, total, nominal, v:fraction===1?0:nominal, done:total*fraction, paused:false, deleted:false, selected:false };
  }
  function complete(t){return t.done>=t.total}
  function matches(t,k) {
    if (k==='trash') return t.deleted;
    if (t.deleted) return false;
    if (k==='running') return !complete(t);
    if (k==='done') return complete(t);
    return k==='all' || k===t.type;
  }
  function list(){
    const term = search.value.trim().toLowerCase();
    const a = tasks.filter(t => matches(t,filter) && t.name.toLowerCase().includes(term));
    if (sort===1) a.sort((a,b)=>b.total-a.total);
    if (sort===2) a.sort((a,b)=>a.name.localeCompare(b.name,'zh'));
    return a;
  }
  function targets() {
    const a=list();
    return (a.some(t=>t.selected)?a.filter(t=>t.selected):a).filter(t=>!complete(t)||t.deleted);
  }
  function batch() {
    const chosen=targets(), b=$('#batch');
    const check=$('#selectPage'), a=list(), n=a.filter(t=>t.selected).length;
    check.disabled=!a.length;
    check.checked=n>0&&n===a.length;
    check.indeterminate=n>0&&n<a.length;
    b.disabled=!chosen.length;
    b.style.opacity=chosen.length?'1':'.55';
    const op=filter==='trash'?'恢复':(chosen.some(t=>!t.paused)||!chosen.length?'暂停':'继续');
    b.innerHTML=icon({恢复:'restore',暂停:'pause-all',继续:'play'}[op])+(chosen.some(t=>t.selected)?'所选':'全部')+op;
  }
  function tabs() {
    $('#filters').innerHTML=groups.map(([key,label,sym])=>{
      const n=tasks.filter(t=>matches(t,key)).length;
      return '<button class="'+(filter===key?'active':'')+'" aria-pressed="'+(filter===key)+'" data-act="filter" data-key="'+key+'">'+icon(sym)+label+(n?'<span class="count">'+n+'</span>':'')+'</button>';
    }).join('');
    $('#types').innerHTML=Object.entries(meta).map(([k,[label]])=>'<button data-act="filter" data-key="'+k+'" aria-pressed="'+(filter===k)+'" class="'+(filter===k?'active':'')+'"><img src="art/'+k+'.svg" alt="">'+label+'</button>').join('');
  }
  function tool(act,sym,label,style='') {
    return '<button data-act="'+act+'" title="'+label+'" aria-label="'+label+'" class="'+style+'">'+icon(sym)+'</button>';
  }
  function row(t) {
    const done=complete(t);
    let state=done?'已完成':t.paused?'已暂停':'下载中';
    const first=done?(t.files?.length>1?'':tool('verify','check-circle','校验文件','key-op')):t.paused?tool('pause','play','继续下载','key-op'):tool('pause','pause','暂停下载','key-op');
    const actions=t.deleted?
      tool('restore','restore','还原记录','key-op')+tool('info','info','任务详情')+tool('remove','trash','永久删除记录','danger'):
      first+tool('folder','folder','预览保存位置')+tool('copy','link','复制示例链接')+tool('info','info','任务详情')+tool('remove','trash','移至回收站','danger');
    const data = done?'<span>'+size(t.total)+'</span>':'<span class="percent"></span><span class="counter"></span><span class="time"></span>';
    return '<div class="row '+(done?'done':t.paused?'paused':'')+'" data-id="'+t.id+'">'+
      '<input type="checkbox" aria-label="选择 '+t.name+'" '+(t.selected?'checked':'')+'>'+
      '<div class="iconbox" style="--tint:'+meta[t.type][1]+'"><img src="art/'+t.type+'.svg" alt=""></div>'+
      '<div class="rowmain"><div class="fname"><button class="filename" data-act="info" title="查看任务详情">'+t.name+'</button><span class="transfer"></span><span class="state">'+icon(done?'check-circle':t.paused?'pause':'arrow-down')+state+'</span></div>'+
      (done?'':'<div class="progress"><i></i></div>')+'<div class="fdata">'+data+'<div class="rowacts">'+actions+'</div></div></div></div>';
  }
  function render() {
    const saved = document.activeElement?.closest('[data-act]');
    const key = saved?.dataset.key;
    const rowId = saved?.closest('.row')?.dataset.id;
    const a=list();
    tabs();
    $('#listName').textContent=groups.find(g=>g[0]===filter)?.[1]||meta[filter][0];
    $('#num').textContent=a.length;
    $('#sort').innerHTML=icon('sort')+['最新添加','文件大小','文件名称'][sort]+icon('chevron-down');
    $('#limit').innerHTML=icon('speed')+(limit?limit+' MB/s':'不限速');
    batch();
    rows.innerHTML=a.length?a.map(row).join(''):'<div class="empty">'+'<img src="art/falcon.png" alt="" width="104"><span>'+(search.value?'未找到匹配的演示任务':filter==='trash'?'回收站是空的':'此分类暂无任务')+'</span><button data-act="showall">查看全部任务</button></div>';
    if (key || rowId) app.querySelector(key?'[data-key="'+key+'"]':'[data-id="'+rowId+'"] [data-act="'+saved.dataset.act+'"]')?.focus({preventScroll:true});
    paint();
  }
  function paint(){
    let total=0;
    tasks.forEach(t=>{
      total+=t.v;
      if(complete(t))return;
      const el=rows.querySelector('[data-id="'+t.id+'"]');
      if(!el)return;
      const pct=Math.min(99.9,100*t.done/t.total).toFixed(1)+'%';
      el.querySelector('.progress i').style.width=pct;
      el.querySelector('.transfer').textContent=speed(t.v);
      el.querySelector('.percent').textContent=pct;
      el.querySelector('.counter').textContent=size(t.done)+' / '+size(t.total);
      const secs=Math.min(3599,Math.ceil((t.total-t.done)/Math.max(.01,t.v)));
      el.querySelector('.time').textContent=t.paused?'已暂停':'剩余 00:'+String(Math.floor(secs/60)).padStart(2,'0')+':'+String(secs%60).padStart(2,'0');
    });
    $('#net').textContent=speed(total);
    if(!total)samples.fill(0);
    const points=samples.map((v,i)=>i*4+','+(24-21*v/Math.max(90,...samples))).join(' ');
    $('#spark').innerHTML='<path d="M0 26L'+points+'L108 26Z" fill="#147bff21"/><polyline fill="none" stroke="#1170ff" stroke-width="1.6" points="'+points+'"/>';
    if(updateDetails)updateDetails();
  }
  function run(elapsed) {
    clock+=elapsed;
    let changed=false;
    const active=tasks.filter(t=>!t.paused&&!complete(t)&&!t.deleted);
    const weight=active.reduce((s,t)=>s+t.nominal,0);
    let total=0;
    for (let t of tasks) {
      if(!active.includes(t)){t.v=0;continue}
      const factor=1+0.064*Math.sin(clock*2+t.id*3)+.049*Math.cos(clock*5.8+t.id);
      t.v=t.nominal*factor;
      if(limit)t.v=Math.min(t.v,limit*t.nominal/weight);
      t.done=Math.min(t.total,t.done+t.v*elapsed);
      if(complete(t)){changed=true;t.v=0;t.selected=false}
      total+=t.v;
    }
    if(elapsed>0 && total>0){samples.push(total);samples.shift()}
    if(changed||!elapsed)render();else paint();
    if(changed && !touched && tasks.every(complete)) {
      setTimeout(()=>{if(!touched && tasks.every(complete))start()},3000);
    }
  }
  function dismiss(){
    detail=null;updateDetails=null;layer.style.removeProperty('backdrop-filter');layer.hidden=true;layer.replaceChildren();
    app.querySelectorAll(':scope > :not(#overlay)').forEach(e=>e.inert=false);
    if(previous?.isConnected)previous.focus({preventScroll:true});
    previous=null;
  }
  function modal(title,content){
    $('#notice').hidden=true;
    if(layer.hidden)previous=document.activeElement;
    updateDetails=null;layer.scrollTop=0;
    app.querySelectorAll(':scope > :not(#overlay)').forEach(e=>e.inert=true);
    layer.innerHTML='<section class="dialog" role="dialog" aria-labelledby="dialog-title"><div class="dialoghead"><h3 id="dialog-title">'+title+'</h3>'+tool('dismiss','close','关闭弹窗','circle')+'</div>'+content+'</section>';
    layer.hidden=false;
    layer.querySelector('button').focus({preventScroll:true});
    if(!demo.classList.contains('enlarged') && (layer.getBoundingClientRect().top<64 || layer.getBoundingClientRect().bottom>innerHeight))app.scrollIntoView({block:'center'});
  }
  function notice(message) {
    const n=$('#notice');
    n.hidden=false;n.textContent=message;
    clearTimeout(noticeTimer);noticeTimer=setTimeout(()=>n.hidden=true,2200);
  }
  function sourceOf(t) {
    if(t.name===initial[4][0])return 'https://github.com/arekan556/Peregrine-Falcon/releases/download/v1.0.0/Peregrine-Falcon-1.0-windows-x64.zip';
    if(t.protocol==='BitTorrent')return 'magnet:?xt=urn:btih:0000000000000000000000000000000000000000&dn='+encodeURIComponent(t.name);
    if(t.protocol==='eD2k')return 'ed2k://|file|'+encodeURIComponent(t.name)+'|'+Math.round(t.total*1048576)+'|00000000000000000000000000000000|/';
    return 'https://downloads.example.invalid/'+encodeURIComponent(t.name);
  }
  function showDetails(t) {
    detail=t;
    updateDetails=window.showTaskDetails({task:t,modal,icon,size,speed,source:sourceOf(t),verify});
    updateDetails();
  }
  function verify(t){
    const release=t.name===initial[4][0], digest=release?'99d57e485869b90ff442e087ba4b7214c6f63b270d10ed9da1315749f6a24149':'d7a8fbb307d7809469ca9abcb0082e4f8d5651e46d3cdb762d02d0bf37c9e592';
    modal('校验文件','<p class="filetitle">'+t.name+'</p><p>'+(release?'以下为演示记录对应的 Peregrine Falcon 1.0.0 发布包摘要，不代表最新版本。':'这里使用示例摘要演示校验流程。')+'网页不会读取本地文件。</p>'+
      '<code class="sumtext">'+digest+'</code><label for="expected">比对 SHA-256</label><input id="expected" placeholder="粘贴摘要或校验清单中的一行" autocomplete="off">'+
      '<div class="pair"><button id="example" class="mini">填入示例</button><span id="result" role="status"></span></div><button id="compare" class="confirm">比对</button>');
    const v=$('#expected'),r=$('#result');
    $('#example').onclick=()=>{v.value=digest;r.textContent=''};
    v.oninput=()=>r.textContent='';
    $('#compare').onclick=()=>{
      const hash=v.value.trim().split(/\s+/)[0].toLowerCase();
      const valid=/^[a-f0-9]{64}$/.test(hash);
      r.style.color=hash===digest?'#007861':'#b92727';
      r.textContent=!valid?'请输入 64 位十六进制摘要':hash===digest?'摘要一致':'摘要不一致';
    };
  }
  function askRemove(t){
    detail=t;
    modal(t.deleted?'永久删除记录？':'移至回收站？','<p class="filetitle">'+t.name+'</p><p>'+(t.deleted?'只删除这条演示记录，已完成的文件会保留。':complete(t)?'只移除这条任务记录，已完成的文件会保留。':'只移除这条任务。桌面版移除未完成任务可能丢失部分数据。')+'</p><div class="decision"><button class="mini" data-act="dismiss">取消</button><button class="confirm erase" data-act="confirm-remove">'+(t.deleted?'永久删除':'移至回收站')+'</button></div>');
  }
  function intake(items,immediate){
    const added=[],previousItems=[];
    for(const item of items){
      const existing=tasks.find(t=>!t.deleted&&t.name===item.name&&JSON.stringify(t.files)===JSON.stringify(item.files));
      if(existing){previousItems.push(existing);continue}
      const t=make([item.name,item.type,item.total,0,item.nominal]);
      added.push(Object.assign(t,item,{paused:!immediate}));
    }
    dismiss();
    if(!added.length && previousItems.length===1){showDetails(previousItems[0]);return}
    tasks.unshift(...added);clearFilter();sort=0;run(0);
    notice((added.length?'已添加 '+added.length+' 项':'')+(previousItems.length?' 已跳过 '+previousItems.length+' 个重复任务':''));
  }
  function hideWindow(mode){
    enlarge(false);dismiss();
    closeMode=mode;suspended=mode==='exit';app.hidden=true;
    $('#reopen').hidden=false;
    $('#reopen').innerHTML='<img src="art/app.png" width="36" height="36" alt="">'+(suspended?'重新打开演示':'已收至托盘，点击恢复演示');
  }
  function closeWindow(){
    if(closeMode){hideWindow(closeMode);return}
    modal('关闭窗口时','<p>本次演示会记住选择，可在设置中更改。</p><label class="preset"><input type="radio" name="closeMode" value="tray" checked>收至系统托盘，继续下载</label><label class="preset"><input type="radio" name="closeMode" value="exit">退出程序，保留进度</label><div class="decision"><button class="mini" data-act="dismiss">取消</button><button class="confirm" data-act="close-confirm">收至托盘</button></div>');
    layer.querySelectorAll('[name=closeMode]').forEach(el=>el.onchange=()=>{layer.querySelector('.confirm').textContent=el.value==='tray'?'收至托盘':'退出程序'});
  }
  function choose(title,items,act,selection,desc){
    modal(title,'<p>'+desc+'</p>'+items.map((item,i)=>'<label class="preset"><input type="radio" name="option" value="'+i+'" '+(i===selection?'checked':'')+'>'+item+'</label>').join('')+'<button class="confirm" data-act="'+act+'">'+(act==='add'?'开始演示':'应用')+'</button>');
  }
  function enlarge(on) {
    demo.classList.toggle('enlarged',on);
    const b=app.querySelector('[data-act=max]');
    b.title=on?'还原':'放大';
    b.setAttribute('aria-label',b.title+'演示');
    b.innerHTML=icon(on?'restore':'maximize');
  }
  function minimize(on) {
    min=on;
    app.classList.toggle('min',on);
    app.querySelector('[data-act=min]').setAttribute('aria-label',on?'还原演示':'最小化演示');
    app.querySelector('[data-act=min]').title=on?'还原':'最小化';
  }
  function clearFilter(k='all'){
    filter=k;search.value='';rows.scrollTop=0;tasks.forEach(t=>t.selected=false);
  }
  function start(){
    dismiss();minimize(false);enlarge(false);app.hidden=false;$('#reopen').hidden=true;
    app.classList.remove('compact');app.style.removeProperty('--blur');app.style.removeProperty('--opacity');
    closeMode='';suspended=false;$('#notice').hidden=true;
    id=0;tasks=initial.map(make);clock=0;limit=0;sort=0;clearFilter();
    samples=Array.from({length:28},(_,i)=>i<3?i*22:67+Math.sin(i*2.15)*8+5*Math.sin(i*.82));
    run(0);
  }
  const limits=[0,10,25,50];
  app.addEventListener('click',e=>{
    const button=e.target.closest('[data-act]');
    if(e.target===layer){dismiss();return}
    if(min){minimize(false);if(!button||button.dataset.act==='min')return}
    if(!button)return;
    touched=true;
    const act=button.dataset.act;
    const t=tasks.find(x=>x.id===Number(button.closest('.row')?.dataset.id)) || detail;
    const choice=Number(layer.querySelector(':checked')?.value);
    switch(act) {
      case 'filter':clearFilter(button.dataset.key);break;
      case 'showall':clearFilter();break;
      case 'pause':t.paused=!t.paused;break;
      case 'sort':sort=(sort+1)%3;rows.scrollTop=0;break;
      case 'compact':app.classList.toggle('compact');return;
      case 'folder':modal('保存位置预览','<p>演示任务的目标位置</p><p class="filetitle">'+t.folder+' / '+t.name+'</p><p>桌面版会在资源管理器中打开对应目录。</p>');return;
      case 'copy':{
        const source=sourceOf(t);
        Promise.resolve().then(()=>navigator.clipboard.writeText(source)).then(()=>notice('已复制链接')).catch(()=>{
          modal('复制链接','<p>请选中下面的地址复制。</p><textarea class="copy-source" readonly aria-label="示例地址"></textarea>');
          $('.copy-source').value=source;$('.copy-source').select();
        });return;
      }
      case 'remove':askRemove(t);return;
      case 'confirm-remove':
        if(t.deleted){tasks=tasks.filter(q=>q!==t);notice('已永久删除记录')}
        else{t.deleted=true;t.selected=false;t.paused=true;notice('已移至回收站')}
        dismiss();break;
      case 'restore':t.deleted=false;t.selected=false;t.paused=!complete(t);notice('已还原记录');break;
      case 'info':showDetails(t);return;
      case 'verify':verify(t);return;
      case 'detail':
        if(t.deleted)t.deleted=false;else if(!complete(t))t.paused=!t.paused;
        dismiss();break;
      case 'batch':{
        const group=targets(),pause=group.some(t=>!t.paused);
        group.forEach(t=>{if(t.deleted){t.deleted=false;t.selected=false}else t.paused=pause});break;
      }
      case 'new':window.showIntake({modal,dismiss,submit:intake,icon});return;
      case 'limit':choose('下载限速',limits.map(n=>n?n+' MB/s':'不限速'),'apply',limits.indexOf(limit),'调整演示中所有下载任务的总速度上限。');return;
      case 'apply':limit=limits[choice];dismiss();break;
      case 'settings':{
        const curr=Math.round(100-parseFloat(app.style.getPropertyValue('--blur')||28)/.56);
        modal('演示设置','<p>调节玻璃透明度，预览背景变化。</p><label for="glass">透明度　<output id="read">'+curr+'%</output></label><input id="glass" type="range" min="0" max="100" value="'+curr+'"><div class="stats"><span>磨砂</span><span>通透</span></div><label class="preset"><input type="checkbox" id="keepTray" '+(closeMode==='exit'?'':'checked')+'>关闭窗口时收至托盘</label><button data-act="save-options" class="confirm">保存设置</button>');
        $('#glass').oninput=evt=>{
          const v=+evt.target.value;
          $('#read').value=v+'%';
          app.style.setProperty('--blur',((100-v)*.56)+'px');
          app.style.setProperty('--opacity',.4+.006*v);
          layer.style.backdropFilter='none';
        };return;
      }
      case 'save-options':closeMode=$('#keepTray').checked?'tray':'exit';dismiss();return;
      case 'dismiss':dismiss();return;
      case 'min':enlarge(false);minimize(true);return;
      case 'max':enlarge(!demo.classList.contains('enlarged'));return;
      case 'close':closeWindow();return;
      case 'close-confirm':hideWindow(layer.querySelector('[name=closeMode]:checked').value);return;
    }
    run(0);
  });
  rows.addEventListener('dblclick',e=>{
    const row=e.target.closest('.row');
    if(row&&!e.target.closest('button,input')&&layer.hidden)showDetails(tasks.find(t=>t.id===+row.dataset.id));
  });
  app.addEventListener('change',e=>{
    touched=true;
    if(e.target.id==='selectPage'){list().forEach(t=>t.selected=e.target.checked);render();return}
    if(!e.target.matches('.row input'))return;
    tasks.find(t=>t.id===+e.target.closest('.row').dataset.id).selected=e.target.checked;
    batch();
  });
  search.addEventListener('input',()=>{touched=true;rows.scrollTop=0;render()});
  document.addEventListener('keydown',e=>{
    if(e.ctrlKey&&layer.hidden&&app.contains(document.activeElement)&&['1','2','3','4'].includes(e.key)){e.preventDefault();clearFilter(groups[+e.key-1][0]);render();return}
    if(e.key==='Escape') {
      if(!layer.hidden)dismiss();
      else if(demo.classList.contains('enlarged'))enlarge(false);
      else if(min)minimize(false);
    }
    if(e.ctrlKey&&e.key.toLowerCase()==='f'&&app.contains(document.activeElement)&&layer.hidden){
      e.preventDefault();search.focus();search.select();
    }
  });
  $('#reset').onclick=()=>{touched=false;start()};
  $('#reopen').onclick=()=>{suspended=false;app.hidden=false;$('#reopen').hidden=true;minimize(false)};
  $('#try').addEventListener('click',()=>{touched=false;start()});
  document.querySelector('nav a[href="#demo"]').addEventListener('click',()=>{if (app.hidden||min)$('#reopen').click()});
  new IntersectionObserver(([entry])=>{showing=entry.isIntersecting},{threshold:0}).observe(app);
  document.addEventListener('visibilitychange',()=>{if(document.hidden)showing=false;else showing=app.getBoundingClientRect().top<innerHeight && app.getBoundingClientRect().bottom>0});
  start();
  setInterval(()=>{if((showing || app.hidden&&!suspended || min)&&!document.hidden && (!reduced.matches || demo.matches(':focus-within') || location.hash==='#demo'))run(.7)},700);
})();
