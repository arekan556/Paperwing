(() => {
  'use strict';
  const one = s => document.querySelector(s);
  const all = s => [...document.querySelectorAll(s)];
  const root = document.documentElement;
  const reduce = matchMedia('(prefers-reduced-motion: reduce)');
  const langButton = one('#lang');
  const strings = [];
  // Keep the Chinese page usable on its own, including from a local folder.
  for (const [key, attribute] of [['en',''], ['label','aria-label'], ['alt','alt']]) {
    for (const node of all('[data-' + key + ']')) {
      const zh = attribute ? node.getAttribute(attribute) : node.textContent;
      const en = node.dataset[key];
      strings.push(english => {
        const value = english ? en : zh;
        if (attribute) node.setAttribute(attribute, value);
        else node.textContent = value;
      });
    }
  }
  const title = document.title;
  const meta = one('meta[name=description]');
  const description = meta.content;
  function setLanguage(english) {
    root.lang = english ? 'en' : 'zh-CN';
    document.title = english ? 'Paperwing · Download manager for Windows' : title;
    meta.content = english ? 'Manage web downloads, magnets and torrents on your PC with Paperwing. No account or installation required. Includes an optional Edge and Chrome extension.' : description;
    strings.forEach(update => update(english));
    const label = langButton.querySelector('span');
    label.lang = english ? 'zh-CN' : 'en';
    label.textContent = english ? '中文' : 'English';
  }
  langButton.hidden = false;
  if (new URLSearchParams(location.search).get('lang') === 'en') setLanguage(true);
  langButton.addEventListener('click', () => {
    const english = root.lang !== 'en';
    setLanguage(english);
    const url = new URL(location.href);
    if (english) url.searchParams.set('lang', 'en');
    else url.searchParams.delete('lang');
    try { history.replaceState(null, '', url); } catch { /* Some file viewers block history changes. */ }
  });

  const topbar = one('.topbar');
  const toggle = one('#toggle');
  toggle.hidden = false;
  function setMenu(open) {
    topbar.classList.toggle('open', open);
    toggle.setAttribute('aria-expanded', String(open));
    toggle.querySelector('use').setAttribute('href', open ? '#close' : '#menu');
  }
  toggle.addEventListener('click', () => {
    const open = !topbar.classList.contains('open');
    setMenu(open);
    if (open) one('#primary a').focus({preventScroll:true});
  });
  document.addEventListener('click', event => {
    if (!toggle.contains(event.target)) setMenu(false);
  });
  topbar.addEventListener('focusout', event => {
    if (event.relatedTarget && !topbar.contains(event.relatedTarget)) setMenu(false);
  });

  const shots = all('.shot');
  const tabs = all('[role=tab]');
  const panels = all('[role=tabpanel]');
  const viewer = one('#viewer');
  const large = viewer.querySelector('img');
  let current = 0;
  function fillViewer() {
    const active = shots[current].querySelector('img');
    large.src = active.src;
    large.alt = active.alt;
    viewer.classList.remove('actual');
  }
  function select(index, focus = false) {
    if (current === index) return;
    current = (index + tabs.length) % tabs.length;
    tabs.forEach((tab, i) => {
      const chosen = i === current;
      tab.setAttribute('aria-selected', String(chosen));
      tab.tabIndex = chosen ? 0 : -1;
      panels[i].hidden = shots[i].hidden = !chosen;
      shots[i].classList.toggle('fresh', chosen);
    });
    if (viewer.open) fillViewer();
    else {
      if (focus) tabs[current].focus({preventScroll:true});
      const frame = one('.screen').getBoundingClientRect();
      const picker = one('.picks').getBoundingClientRect();
      if (frame.top < -12) {
        const top = Math.min(18, innerHeight - (picker.bottom - frame.top) - 14);
        window.scrollBy({top:frame.top - top, behavior:reduce.matches ? 'instant' : 'smooth'});
      }
    }
  }
  function next(event) {
    const options = {ArrowLeft:current-1, ArrowRight:current+1, Home:0, End:tabs.length-1};
    if (Object.hasOwn(options, event.key)) {
      event.preventDefault();
      select(options[event.key], true);
    }
  }
  one('.picks').hidden = false;
  tabs.forEach((tab, i) => {
    tab.addEventListener('click', () => select(i));
    tab.addEventListener('keydown', next);
  });
  if (typeof viewer.showModal === 'function') {
    shots.forEach(shot => shot.addEventListener('click', event => {
      if (event.ctrlKey || event.shiftKey || event.altKey || event.metaKey) return;
      event.preventDefault();
      fillViewer();
      viewer.showModal();
    }));
    viewer.addEventListener('keydown', next);
    viewer.addEventListener('click', event => {
      if (event.target === large && innerWidth < 1100) {
        viewer.classList.toggle('actual');
        if (viewer.classList.contains('actual')) {
          viewer.scrollTo({left:(viewer.scrollWidth-viewer.clientWidth)/2, top:0});
        }
      } else viewer.close();
    });
    viewer.addEventListener('close', () => {
      viewer.classList.remove('actual');
      shots[current].focus({preventScroll:true});
    });
  }

  // Leave the media URL detached until the visitor requests the film.
  const watch = one('#watch');
  const film = one('#film');
  const video = film.querySelector('video');
  const dismiss = film.querySelector('button');
  const filmError = film.querySelector('.film-error');
  const direct = filmError.querySelector('a');
  watch.hidden = false;
  watch.addEventListener('click', () => {
    if (typeof film.showModal !== 'function') {
      location.assign(video.dataset.src);
      return;
    }
    film.showModal();
    dismiss.focus({preventScroll:true});
    // User initiated playback keeps the original soundtrack and respects
    // any later volume changes made through the native player controls.
    video.src = video.dataset.src;
    video.play().catch(() => {
      // Browsers can require a separate gesture on the native play control.
      if (film.open && !video.error) video.focus({preventScroll:true});
    });
  });
  video.addEventListener('error', () => {
    if (!film.open || !video.hasAttribute('src')) return;
    direct.href = video.dataset.src;
    filmError.hidden = false;
  });
  dismiss.addEventListener('click', () => film.close());
  film.addEventListener('click', event => {
    if (event.target !== film) return;
    const {left,top,right,bottom} = film.getBoundingClientRect();
    if (event.clientX < left || event.clientX > right ||
        event.clientY < top || event.clientY > bottom) film.close();
  });
  // Let Tab move through the browser's native media controls.
  film.querySelector('.film-end').addEventListener('focus', () => dismiss.focus({preventScroll:true}));
  dismiss.addEventListener('keydown', event => {
    if (event.key === 'Tab' && event.shiftKey) {
      event.preventDefault();
      (filmError.hidden ? video : direct).focus({preventScroll:true});
    }
  });
  film.addEventListener('close', () => {
    if (film.open) return;
    video.pause();
    video.removeAttribute('src');
    video.load();
    filmError.hidden = true;
    direct.removeAttribute('href');
    watch.focus({preventScroll:true});
  });
  document.addEventListener('visibilitychange', () => {
    if (document.hidden && film.open) video.pause();
  });
  window.addEventListener('pagehide', () => {
    if (film.open) {
      video.pause();
      film.close();
    }
  });

  const bird = one('.flight');
  let flight;
  function land() {
    flight?.cancel();
    flight = undefined;
    bird.classList.remove('in-flight');
  }
  function motionPolicy() {
    bird.disabled = reduce.matches || !bird.animate;
    if (bird.disabled) land();
  }
  reduce.addEventListener('change', motionPolicy);
  motionPolicy();
  bird.addEventListener('click', () => {
    if (flight) return land();
    const mobile = innerWidth <= 720;
    const arc = [
      [0,0,0,-17,1], [.14,42,-9,-23,.71], [.26,60,-19,-39,.45],
      [.34,65,-27,-80,.31], [.43,52,-36,-159,.23], [.54,4,-31,-195,.25],
      [.68,-58,8,-233,.33], [.76,-64,35,-289,.43], [.86,-40,46,-362,.62],
      [.94,-12,17,-388,.9], [1,0,0,-377,1]
    ];
    bird.classList.add('in-flight');
    flight = bird.animate(arc.map(([offset,x,y,angle,scale]) => ({
      offset, transform:'translate(' + x + '%, ' + y * (mobile ? .63 : 1) + '%) rotate(' + angle + 'deg) scale(' + scale + ')'
    })), {duration:2520,easing:'cubic-bezier(.34,.03,.45,.99)'});
    flight.onfinish = land;
  });
  document.addEventListener('keydown', event => {
    if (event.key !== 'Escape') return;
    land();
    if (topbar.classList.contains('open')) {
      setMenu(false);
      toggle.focus({preventScroll:true});
    }
  });
})();
