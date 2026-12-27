(() => {
  'use strict';
  const added = new WeakMap();
  const stamp = new Intl.DateTimeFormat('sv-SE', {
    year:'numeric', month:'2-digit', day:'2-digit', hour:'2-digit', minute:'2-digit', second:'2-digit'
  });
  const duration = seconds => [Math.floor(seconds/3600), Math.floor(seconds/60)%60, seconds%60]
    .map(value => String(value).padStart(2,'0')).join(':');
  const copyIcon = '<svg class="icon" aria-hidden="true" viewBox="0 0 24 24" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="8" width="13" height="13" rx="2.4"/><path d="M4.8 15.8a2.4 2.4 0 0 1-1.8-2.3V5.4A2.4 2.4 0 0 1 5.4 3h8.1a2.4 2.4 0 0 1 2.3 1.8"/></svg>';

  window.showTaskDetails = function({task,modal,icon,size,speed,source,verify}) {
    const protocol = task.protocol || 'HTTPS';
    const files = task.files?.length ? task.files : [task.name];
    const segments = /^https?$/i.test(protocol) && task.total >= 24 ? 5 : 1;
    const field = (key,label,copy=false) => '<dt>'+label+'</dt><dd><span data-field="'+key+'"></span>'+
      (copy ? '<button type="button" data-field-copy="'+key+'" aria-label="复制'+label+'" title="复制'+label+'">'+copyIcon+'</button>' : '')+'</dd>';
    if(!added.has(task)) added.set(task,stamp.format(new Date(task.addedAt || Date.now())));

    modal('任务详情',`
      <div class="td-grid">
        <section class="td-summary">
          <h4>${icon('info')}概要</h4>
          <dl>
            ${field('name','任务名称',true)}
            ${field('protocol','下载类型')}
            ${field('added','添加时间')}
            ${field('gid','GID',true)}
            ${field('source','下载来源',true)}
          </dl>
        </section>
        <section class="td-activity">
          <h4>${icon('speed')}活动</h4>
          <div class="td-meters">
            <span>下载速度<strong data-field="speed"></strong></span>
            <span>上传速度<strong>0 B/s</strong></span>
            <span>连接数<strong data-field="connections"></strong></span>
          </div>
          <svg class="td-graph" role="img" aria-label="近期模拟下载速度" viewBox="0 0 300 54" preserveAspectRatio="none">
            <defs><linearGradient id="td-fill" x1="0" y1="0" x2="0" y2="1">
              <stop stop-color="#1876ff" stop-opacity=".3"/><stop offset="1" stop-color="#60baff" stop-opacity=".04"/>
            </linearGradient></defs>
            <path d="M0 1H300M0 27H300M0 53H300" stroke="#527aac20"/>
            <path class="td-area" fill="url(#td-fill)"/>
            <path class="td-line" fill="none" stroke="#0866ff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" vector-effect="non-scaling-stroke"/>
            <circle cx="295" r="3.6" fill="#0866ff" stroke="white" stroke-width="1.4"/>
          </svg>
          <dl>${field('time','剩余时间')}</dl>
        </section>
        <section class="td-file">
          <h4>${icon('file')}文件</h4>
          <dl>${field('folder','保存目录',true)}${field('size','文件大小')}</dl>
          <ul></ul>
          <button type="button" class="td-verify" hidden>${icon('check-circle')}校验文件</button>
        </section>
        <section class="td-status">
          <h4>${icon('detail')}状态</h4>
          <div class="td-progress"><span data-field="state"></span><strong data-field="ratio"></strong>
            ${segments>1?'<span class="td-count">'+segments+' 个分段</span>':''}
            <span data-field="amount"></span>
          </div>
          <div class="segments" role="progressbar" aria-label="下载进度">${'<i></i>'.repeat(segments)}</div>
          <div data-field="message"></div>
          <div class="td-location"><span>本地下载</span><button data-act="folder">${icon('folder')}打开目录</button></div>
        </section>
      </div>
      <div class="td-actions">
        <button data-act="remove" ${task.deleted?'hidden':''}>${icon('trash')}删除任务</button>
        <span role="status"></span>
        <button class="mini" data-act="dismiss">关闭</button>
        <button class="confirm" id="detailBtn" data-act="detail"></button>
      </div>`);

    const dialog = document.querySelector('#overlay .dialog');
    dialog.classList.add('task-detail');
    const get = selector => dialog.querySelector(selector);
    get('.dialoghead h3').insertAdjacentHTML('afterbegin',icon('info'));
    get('.dialoghead button').insertAdjacentHTML('beforebegin','<button data-act="copy">'+icon('link')+'复制链接</button>');
    const fields = Object.fromEntries(Array.from(dialog.querySelectorAll('[data-field]'), el=>[el.dataset.field,el]));
    const set = (key,value) => { fields[key].textContent = value; };
    const bytes = Math.round(task.total * 1048576);
    const values = {
      name:task.name, protocol, folder:task.folder || '下载', added:added.get(task),
      gid:protocol.toLowerCase()+'-demo-'+String(task.id).padStart(4,'0'), source,
      size:size(task.total)+' · '+bytes.toLocaleString('zh-CN')+' 字节'
    };
    for(const [key,value] of Object.entries(values)) {
      set(key,value);
      fields[key].title=value;
    }
    for(const name of files) {
      const li=document.createElement('li');
      li.textContent=li.title=name;
      get('.td-file ul').append(li);
    }
    const verifyButton=get('.td-verify');
    verifyButton.onclick=()=>verify(task);
    for(const button of dialog.querySelectorAll('[data-field-copy]')) {
      button.onclick=async()=>{
        const field=fields[button.dataset.fieldCopy];
        const status=get('[role="status"]');
        try {
          await navigator.clipboard.writeText(field.textContent);
          status.textContent='已复制';
        } catch {
          const range=document.createRange();
          range.selectNodeContents(field);
          window.getSelection().removeAllRanges();
          window.getSelection().addRange(range);
          status.textContent='请手动复制';
        }
      };
    }
    const bars=dialog.querySelectorAll('.segments i');
    const samples=[0];
    function plot(current) {
      if(samples.length>=48) samples.shift();
      samples.push(current);
      const scale=42/Math.max(.01,...samples);
      const points=samples.map((value,i)=>(295-(samples.length-1-i)*6)+','+(49-value*scale).toFixed(2));
      const line='M'+points.join('L');
      get('.td-line').setAttribute('d',line);
      get('.td-area').setAttribute('d',line+'L295 53H'+(295-(samples.length-1)*6)+'Z');
      get('.td-graph circle').setAttribute('cy',49-current*scale);
    }
    return function update(){
      if(!dialog.isConnected)return;
      const complete=task.done>=task.total;
      const active=!task.paused&&!task.deleted&&!complete;
      const current=active?task.v:0;
      const pct=complete?100:Math.min(99.9,task.done/task.total*100);
      const time=current>0?duration(Math.ceil((task.total-task.done)/current)):complete?'00:00:00':'—';
      set('state',task.deleted?'已移除':complete?'已完成':task.paused?'已暂停':'下载中');
      set('speed',speed(current));
      set('connections',current>0?Math.min(4,segments):0);
      set('time',time);
      set('ratio',pct.toFixed(1)+'%');
      set('amount',size(task.done)+' / '+size(task.total));
      set('message',task.deleted?'任务已移至回收站。':complete?'下载完成，文件已保存。':task.paused?'已保留进度，继续时将从断点恢复。':current>0?'正在传输，预计剩余 '+time:'等待连接');
      get('.segments').setAttribute('aria-valuenow',pct.toFixed(1));
      bars.forEach((bar,i)=>{
        const offset=segments===1 ? 0 : [1,-1,.5,-.5,0][i]*Math.min(pct,100-pct,17);
        bar.style.setProperty('--part',(pct+offset)+'%');
      });
      verifyButton.hidden=task.deleted||!complete||files.length!==1;
      get('#detailBtn').textContent=task.deleted?'还原记录':complete?'完成':task.paused?'继续':'暂停';
      if(active||samples.at(-1)!==current) plot(current);
      else if(samples.length===1)plot(0);
    };
  };
})();
