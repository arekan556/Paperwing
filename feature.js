(() => {
  'use strict';
  const section = document.querySelector('#features');
  const find = selector => section.querySelector(selector);
  const choices = [...section.querySelectorAll('.choice button')];
  const visual = find('.visual');
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  const part = (target, value) => target.style.setProperty('--part', value + '%');

  // Keep the static illustration legible before it enters the viewport.
  const segments = [...section.querySelectorAll('#feature0 .segments i')];
  const speed = find('#speed');
  const curve = find('#curve');
  curve.setAttribute('aria-hidden', 'true');
  curve.innerHTML = `
    <defs><linearGradient id="featureBlue" x1="0" y1="0" x2="0" y2="1">
      <stop stop-color="#378bff" stop-opacity=".34"/>
      <stop offset="1" stop-color="#73caff" stop-opacity=".035"/>
    </linearGradient></defs>
    <path d="M0 24H420M0 49H420M0 74H420M0 97H420" stroke="#3277cd" opacity=".11"/>
    <path fill="url(#featureBlue)"/>
    <path stroke="#1671ff" stroke-width="2.4" stroke-linejoin="round" stroke-linecap="round" fill="none"/>
    <circle cx="414" r="4.7" fill="#1671ff" stroke="white" stroke-width="2"/>`;
  const [, fill, line] = curve.querySelectorAll('path');
  const dot = curve.querySelector('circle');
  const sample = n => 47 + 5 * Math.sin(n / 5) + 3 * Math.sin(n / 1.4) +
    1.8 * Math.cos(n * 2.3) - 7 * Math.pow(Math.sin(n / 9.2), 16);
  let tick = 0;
  function draw() {
    const values = Array.from({length: 70}, (_, i) => sample(tick + i));
    const path = values.map((v, i) => (i ? 'L' : 'M') + i * 6 + ' ' + (98 - v * 1.5).toFixed(1)).join('');
    const last = values[values.length - 1];
    fill.setAttribute('d', path + 'V98H0Z');
    line.setAttribute('d', path);
    dot.setAttribute('cy', 98 - last * 1.5);
    speed.textContent = last.toFixed(1) + ' MB/s';
    const phase = (tick + 44) % 100;
    [1.8, .6, 1.3, .82, 1.1, .56].forEach((rate, index) => {
      const shared = Math.max(0, phase - 56) * (1 - rate) * 1.8;
      part(segments[index], Math.min(100, phase * rate + Math.max(0, shared)));
    });
    tick++;
  }
  draw();
  let timer, visible = false;
  function sync() {
    clearInterval(timer);
    if (visible && !document.hidden && !reduced.matches && !find('#feature0').hidden) {
      timer = setInterval(draw, 240);
    }
  }
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    sync();
  }).observe(visual);
  document.addEventListener('visibilitychange', sync);
  reduced.addEventListener('change', sync);
  choices.forEach(button => button.addEventListener('click', () => {
    choices.forEach(item => {
      const active = item === button;
      item.parentElement.classList.toggle('active', active);
      item.setAttribute('aria-expanded', String(active));
      find('#' + item.getAttribute('aria-controls')).hidden = !active;
    });
    sync();
    if (visual.getBoundingClientRect().top >= find('.feature-text').getBoundingClientRect().bottom - 1 &&
        visual.getBoundingClientRect().bottom > innerHeight) {
      visual.scrollIntoView({block: 'nearest', behavior: reduced.matches ? 'instant' : 'smooth'});
    }
  }));

  const resume = find('#resume');
  const source = find('#sourceState');
  source.setAttribute('aria-live', 'polite');
  const progress = value => {
    part(find('#continuing'), value);
    find('#rate').textContent = value + '%';
  };
  progress(68);
  resume.addEventListener('click', () => {
    progress(68);
    resume.disabled = true;
    source.textContent = '正在核对文件';
    resume.textContent = '校验中…';
    setTimeout(() => {
      source.textContent = '文件一致，继续下载';
      resume.textContent = '续传中…';
      let value = 68;
      const transfer = setInterval(() => {
        value = Math.min(100, value + (reduced.matches ? 32 : 1));
        progress(value);
        if (value === 100) {
          clearInterval(transfer);
          source.textContent = '下载完成';
          resume.textContent = '重新演示';
          resume.disabled = false;
        }
      }, reduced.matches ? 650 : 92);
    }, 750);
  });

  const amount = find('#amount');
  amount.setAttribute('aria-live', 'polite');
  function updateAmount() {
    const selected = section.querySelectorAll('#feature2 input:checked');
    find('#btCount').textContent = '已选 '+selected.length+' / 3 项';
    amount.textContent = [...selected].reduce((sum, box) => sum + Number(box.value), 0) + ' MB';
  }
  find('#feature2').addEventListener('change', updateAmount);
  updateAmount();
  const cap = find('#siteRange');
  const times = [...section.querySelectorAll('[data-night]')];
  let night = false;
  function showLimit() {
    const actual = Math.min(+cap.value,night?Infinity:2);
    find('#siteCap').textContent = cap.value+' MB/s';
    find('#timeCap').textContent = night?'不限速':'2 MB/s';
    find('#effectiveCap').textContent = actual+' MB/s';
    part(find('#capBar'),actual*100/16);
    times.forEach(b=>b.setAttribute('aria-pressed',String(Boolean(+b.dataset.night)===night)));
  }
  times.forEach(b=>b.onclick=()=>{night=Boolean(+b.dataset.night);showLimit()});
  cap.oninput=showLimit;
  showLimit();
})();
