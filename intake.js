(() => {
  'use strict';
  const magnet = '飞行摄影 · 教程与素材';
  const entries = [
    {name:'阿尔卑斯 · 云海 4K.mp4',type:'video',total:2760,nominal:48,protocol:'HTTPS'},
    {name:magnet,type:'archive',nominal:26,protocol:'BitTorrent'},
    {name:'徒步路线图.pdf',type:'document',total:125,nominal:12,protocol:'eD2k'}
  ];
  const contents = [
    {name:'01 · 飞行指南.pdf',total:6},
    {name:'02 · 高空摄影.mp4',total:132},
    {name:'03 · 调色素材.zip',total:18},
    {name:'版权说明.txt',total:15/1024}
  ];
  const amount = files => files.reduce((sum,file)=>sum+file.total,0);
  const size = mb => !mb ? '0 MB' : mb < 1 ? (mb*1024).toFixed(1)+' KB' : mb.toFixed(1)+' MB';

  window.showIntake = function({modal,dismiss,submit,icon}){
    const checked = entries.map(()=>true);
    let files = contents.map(()=>true);
    let immediate = true, folder = '下载';

    function open(picking=false) {
      // Keep an independent draft so Escape and Cancel leave the selection intact.
      const selected = picking ? files.slice() : checked;
      const data = picking ? contents : entries;
      const selectedFiles = contents.filter((_,i)=>files[i]);
      const parts = data.map(({name,protocol,total},i)=>{
        const note = picking ? '' : ['HTTPS · 复制链接','磁力链接 · 已选 '+selectedFiles.length+' / '+contents.length+' 项','eD2k · 浏览器扩展'][i];
        const glyph = picking ? 'file' : protocol==='BitTorrent' ? 'torrent' : 'link';
        const extra = picking ? '<span class="intake-size">'+size(total)+'</span>'
          : i===1 ? '<button type="button" class="mini" id="intake-choose">选择文件</button>'
          : i===0 ? '<span class="intake-badge" title="相同链接只添加一次">合并 2 条</span>' : '';
        return '<div class="intake-item"><label><input type="checkbox" aria-label="'+name+'" '+(selected[i]?'checked':'')+'>'+
          '<span class="intake-glyph">'+icon(glyph)+'</span><span class="intake-name" title="'+name+'">'+name+
          (note?'<small>'+note+'</small>':'')+'</span></label>'+extra+'</div>';
      }).join('');

      const preferences = '<label class="intake-switch"><input type="checkbox" id="intake-immediate" role="switch" '+(immediate?'checked':'')+'>添加后立即下载</label>'+
        '<label class="intake-destination">保存到<span><select id="intake-folder" aria-label="模拟保存目录">'+
        ['下载','桌面','视频','文档'].map(f=>'<option '+(f===folder?'selected':'')+'>'+f+'</option>').join('')+
        '</select>'+icon('chevron-down')+'</span></label>';
      const title = picking ? '选择文件' : '新建下载';
      modal(title, '<div class="intake-body">'+
        (picking?'<div class="intake-source">'+magnet+'</div>':'')+
        '<div class="intake-list"><div class="intake-head"><label><input type="checkbox" id="intake-all">全选</label>'+
        '<output aria-live="polite" id="intake-count"></output></div>'+parts+'</div>'+
        (picking?'':preferences)+
        '<div class="intake-actions"><span id="intake-hint"></span><button type="button" class="mini" id="intake-cancel">取消</button>'+
        '<button type="button" class="confirm" id="intake-submit"></button></div></div>');
      const panel = document.querySelector('#overlay .dialog');
      panel.classList.add('intake-panel');
      panel.classList.toggle('intake-files',picking);
      const get = id=>panel.querySelector('#intake-'+id);
      const all = get('all'), go = get('submit');
      const inputs = [...panel.querySelectorAll('.intake-item input')];
      panel.querySelector('h3').insertAdjacentHTML('afterbegin',icon(picking?'torrent':'download'));
      function update() {
        const count = selected.filter(Boolean).length;
        all.checked = count===data.length;
        all.indeterminate = count>0 && !all.checked;
        get('count').textContent = '已选 '+count+' / '+data.length+' 项'+(picking?' · '+size(amount(contents.filter((_,i)=>selected[i]))):'');
        get('hint').textContent = count?(picking?'确认后返回新建下载':'仅演示，不会下载文件'):'请至少勾选一项';
        go.disabled = !count;
        go.textContent = picking?'确认选择':immediate?'立即下载':'添加任务';
      }
      function selectAll(value) {
        selected.fill(value);
        inputs.forEach(el=>el.checked=value);
        update();
      }
      all.onchange=()=>selectAll(all.checked);
      inputs.forEach((el,i)=>el.onchange=()=>{selected[i]=el.checked;update()});
      if (!picking) {
        get('choose').onclick=()=>open(true);
        get('immediate').onchange=e=>{immediate=e.target.checked;update()};
        get('folder').onchange=e=>{folder=e.target.value};
      }
      function back() {
        if (!picking) return dismiss();
        open();
        document.getElementById('intake-choose').focus({preventScroll:true});
      }
      if (picking) {
        const close=panel.querySelector('.dialoghead button');
        close.removeAttribute('data-act');
        close.onclick=back;
      }
      get('cancel').onclick=back;
      go.onclick=()=>{
        if (go.disabled) return;
        if (picking) {
          files=selected;
          checked[1]=true;
          return back();
        }
        const tasks=entries.filter((_,i)=>checked[i]).map(item=>{
          const task={...item,folder};
          if (task.protocol==='BitTorrent') {
            task.files=selectedFiles.map(f=>f.name);
            task.total=amount(selectedFiles);
          }
          return task;
        });
        if (tasks.length)submit(tasks,immediate);
      };
      panel.onkeydown=e=>{
        if (e.target.matches('select'))return;
        const key=e.key.toLowerCase();
        const index=inputs.indexOf(e.target);
        if (key==='escape' && picking) back();
        else if (e.ctrlKey && key==='a') selectAll(true);
        else if (e.ctrlKey && key==='enter') go.click();
        else if (index>=0 && (key==='arrowup'||key==='arrowdown')) {
          inputs[Math.max(0,Math.min(inputs.length-1,index+(key==='arrowup'?-1:1)))].focus();
        } else return;
        e.preventDefault();
        e.stopPropagation();
      };
      update();
    }
    open();
  };
})();
