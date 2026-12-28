/* Manual downloads only. The desktop application's signed manifest is independent. */
(function (root, factory) {
  const releaseLinks = factory();
  if (typeof module === 'object' && module.exports) module.exports = releaseLinks;
  else if (root.document && typeof root.fetch === 'function') {
    releaseLinks.init(root.document, root.fetch.bind(root)).catch(() => {});
  }
})(typeof window !== 'undefined' ? window : globalThis, function () {
  'use strict';
  const repo = 'arekan556/Peregrine-Falcon';
  const releases = 'https://github.com/' + repo + '/releases';
  const latest = releases + '/latest';
  const api = 'https://api.github.com/repos/' + repo + '/releases/latest';
  const version = /^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
  const extensionName = /^Peregrine-Falcon-Extension-\d+(?:\.\d+){1,3}\.zip$/;
  const digestPattern = /^sha256:([a-f0-9]{64})$/i;

  function selectRelease(release) {
    if (!release || release.draft !== false || release.prerelease !== false ||
        typeof release.tag_name !== 'string' || !Array.isArray(release.assets)) return null;
    const tag = release.tag_name;
    const match = version.exec(tag);
    if (!match) return null;
    const [major, minor, patch] = match.slice(1);
    const display = patch === '0' ? major + '.' + minor : major + '.' + minor + '.' + patch;
    const desktopNames = new Set([
      'Peregrine-Falcon-' + display + '-windows-x64.zip',
      'Peregrine-Falcon-' + major + '.' + minor + '.' + patch + '-windows-x64.zip'
    ]);
    function pick(predicate) {
      const found = release.assets.filter(a => a && typeof a.name === 'string' && predicate(a.name));
      if (found.length !== 1) return null;
      const a = found[0];
      const url = releases + '/download/' + tag + '/' + a.name;
      if (a.state !== 'uploaded' || a.browser_download_url !== url ||
          !Number.isSafeInteger(a.size) || a.size <= 0) return null;
      const digest = typeof a.digest === 'string' ? digestPattern.exec(a.digest) : null;
      return { url, name: a.name, size: a.size, sha256: digest ? digest[1].toLowerCase() : null };
    }
    return { tag, desktop: pick(name => desktopNames.has(name)),
      extension: pick(name => extensionName.test(name)), checksums: pick(name => name === 'SHA256SUMS') };
  }

  async function init(doc, fetcher) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 6000);
    try {
      const response = await fetcher(api, {
        headers: { Accept: 'application/vnd.github+json' }, credentials: 'omit',
        referrerPolicy: 'no-referrer', cache: 'no-cache', signal: controller.signal
      });
      if (!response.ok) return null;
      const data = selectRelease(await response.json());
      if (!data) return null;
      const setText = (selector, value) => {
        doc.querySelectorAll(selector).forEach(el => { el.textContent = value; });
      };
      const setLink = (kind, asset) => {
        if (!asset) return;
        doc.querySelectorAll('[data-release-download="' + kind + '"]').forEach(el => {
          el.href = asset.url;
        });
      };
      setLink('desktop', data.desktop);
      setLink('extension', data.extension);
      // Only publish a direct checksum link together with a resolved desktop asset.
      // Both belong to the same release, never a mix of old and new release data.
      if (data.desktop) {
        setLink('checksums', data.checksums);
        setText('[data-release-version]', data.tag + ' 正式版');
        setText('[data-release-size]', (data.desktop.size / 1048576).toFixed(1) + ' MiB');
        if (data.desktop.sha256) setText('[data-release-hash]', data.desktop.sha256);
      }
      return data;
    } catch (_) {
      return null; // HTML keeps safe links to the latest release even without JS or on API failure.
    } finally {
      clearTimeout(timer);
    }
  }

  return { selectRelease, init, latest };
});
