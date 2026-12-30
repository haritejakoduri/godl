// Runs in the page one is on, once its godl button is clicked: what it's
// called, whether there's something to watch, and which files it links to.
(async () => {
  const meta = (name) => { const m = document.querySelector(`meta[property="${name}"], meta[name="${name}"]`); return (m && m.content) || ''; };
  const web = (url) => { if (!url) return ''; try { const u = new URL(url, location.href); return /^https?:$/.test(u.protocol) ? u.href : ''; } catch { return ''; } };
  const TYPES = {
    film: 'mkv mp4 m4v webm avi mov mpg mpeg wmv flv 3gp ogv vob m2ts divx asf f4v mk3d mxf rmvb',
    note: 'mp3 flac m4a m4b ogg opus oga wav aac wma aiff aif ape mka ac3 eac3 amr caf wv tta mpc dsf dff',
    zip: 'zip tar gz tgz bz2 xz zst 7z rar',
    disc: 'iso img dmg',
    app: 'exe msi deb rpm apk appimage flatpak pkg',
    doc: 'pdf epub mobi azw3 doc docx odt xls xlsx ods csv ppt pptx odp',
    torrent: 'torrent',
  };
  const kindOf = (url) => {
    if (url.startsWith('magnet:')) return 'torrent';
    const ext = (/\.([a-z0-9]{2,8})$/i.exec(new URL(url).pathname) || [])[1];
    return ext ? Object.keys(TYPES).find((k) => TYPES[k].split(' ').includes(ext.toLowerCase())) || '' : '';
  };
  const nameOf = (url) => {
    const p = url.startsWith('magnet:') ? new URLSearchParams(url.slice(8)).get('dn') : new URL(url).pathname.split('/').pop();
    try { return decodeURIComponent(p || '') || 'File'; } catch { return p; }
  };

  const videos = [...document.querySelectorAll('video')].filter((v) => v.duration > 0 || v.currentSrc || v.src);
  const v = videos.sort((a, b) => b.clientWidth * b.clientHeight - a.clientWidth * a.clientHeight)[0];
  const files = new Map();
  const add = (url, kind) => { if (url && kind && url !== location.href && files.size < 30 && !files.has(url)) files.set(url, { url, kind, name: nameOf(url), size: 0 }); };
  for (const m of document.querySelectorAll('audio, video, audio source, video source')) {
    const url = web(m.currentSrc || m.getAttribute('src') || '');
    if (url) add(url, kindOf(url) || (m.closest('audio') ? 'note' : 'film'));
  }
  for (const a of document.querySelectorAll('a[href]')) {
    const url = a.protocol === 'magnet:' ? a.href : web(a.href);
    if (url) add(url, kindOf(url) || (a.hasAttribute('download') ? 'file' : ''));
  }

  const found = [...files.values()];
  // How big they are, where the page's own site says so at once.
  await Promise.race([
    new Promise((over) => setTimeout(over, 1500)),
    Promise.all(found.slice(0, 12).filter((f) => f.url.startsWith(location.origin + '/')).map(async (f) => {
      try {
        const r = await fetch(f.url, { method: 'HEAD' });
        if (r.ok) f.size = +r.headers.get('content-length') || 0;
      } catch { /* then without */ }
    })),
  ]);
  return {
    url: location.href,
    title: meta('og:title') || document.title || location.hostname,
    image: web(meta('og:image') || (v && v.poster) || '').replace(/^http:/, 'https:'),
    seconds: v && isFinite(v.duration) ? v.duration : 0,
    height: (v && v.videoHeight) || 0,
    video: !!v || !!meta('og:video') || !!meta('og:video:url') || /^video/.test(meta('og:type')),
    // The page is itself a file, such as an opened PDF.
    kind: kindOf(location.href),
    files: found,
  };
})();
