(() => {
  'use strict';
  const root = document.documentElement;
  const button = document.getElementById('lang');
  if (!document.body.classList.contains('policy')) {
    // The home page changes its own language without reloading.
    const sync = () => document.querySelectorAll('.policy-link').forEach(link => {
      link.href = root.lang === 'en' ? './privacy.html?lang=en' : './privacy.html';
    });
    sync();
    button.addEventListener('click', sync);
    return;
  }

  const title = document.title;
  const meta = document.querySelector('meta[name="description"]');
  const description = meta.content;
  const translations = [...document.querySelectorAll('[data-en]')].map(node => [node, node.textContent]);
  const nav = document.querySelector('nav');
  const navLabel = nav.getAttribute('aria-label');
  const switchLabel = button.querySelector('span');
  function update(english) {
    root.lang = english ? 'en' : 'zh-CN';
    document.title = english ? 'Extension privacy policy · Paperwing' : title;
    meta.content = english ? 'How Paperwing for Microsoft Edge handles links, page resources and downloads, and how to manage access and local records.' : description;
    for (const [node, zh] of translations) node.textContent = english ? node.dataset.en : zh;
    nav.setAttribute('aria-label', english ? nav.dataset.label : navLabel);
    switchLabel.lang = english ? 'zh-CN' : 'en';
    switchLabel.textContent = english ? '简体中文' : 'English';
    document.querySelectorAll('[data-home]').forEach(a => {
      a.href = './' + (english ? '?lang=en' : '') + a.hash;
    });
  }
  update(new URL(location.href).searchParams.get('lang') === 'en');
  button.hidden = false;
  button.addEventListener('click', () => {
    const english = root.lang !== 'en';
    update(english);
    const url = new URL(location.href);
    if (english) url.searchParams.set('lang', 'en');
    else url.searchParams.delete('lang');
    try { history.replaceState(null, '', url); } catch { /* Allow local file previews. */ }
  });
})();
