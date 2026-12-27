(() => {
  const header = document.querySelector('header');
  const menu = document.querySelector('.menu');
  const links = [...document.querySelectorAll('nav a')];
  const sections = links.map(a => document.querySelector(a.hash));
  const flight = document.querySelector('.flight');
  const reduce = matchMedia('(prefers-reduced-motion: reduce)');
  function navigate() {
    header.classList.toggle('frost', scrollY > 20);
    const threshold = Math.max(header.offsetHeight + 60, innerHeight * .33);
    let selected = 0;
    sections.forEach((s, i) => { if (s.getBoundingClientRect().top <= threshold) selected = i; });
    if (innerHeight + scrollY >= document.documentElement.scrollHeight - 4) selected = links.length-1;
    links.forEach((a,i) => i === selected ? a.setAttribute('aria-current','location') : a.removeAttribute('aria-current'));
  }
  function toggle(on) {
    menu.setAttribute('aria-expanded', String(on));
    menu.setAttribute('aria-label', on ? '收起导航' : '展开导航');
    header.classList.toggle('open', on);
  }
  menu.onclick = () => toggle(!header.classList.contains('open'));
  document.addEventListener('click', e => { if (!menu.contains(e.target)) toggle(false); });
  document.addEventListener('keydown', e => { if (e.key==='Escape' && header.classList.contains('open')) {toggle(false); menu.focus();} });
  window.addEventListener('scroll', navigate, {passive:true});
  window.addEventListener('resize', () => { navigate(); if (innerWidth > 740) toggle(false); });
  navigate();
  document.querySelector('.intro').addEventListener('pointermove', e => {
    if (reduce.matches || e.pointerType !== 'mouse') return;
    flight.style.setProperty('--px', (e.clientX / innerWidth - .5)*20+'px');
    flight.style.setProperty('--py', (e.clientY / innerHeight - .5)*15+'px');
  });
  document.querySelector('.intro').addEventListener('pointerleave', () => {
    flight.style.removeProperty('--px');
    flight.style.removeProperty('--py');
  });
})();
