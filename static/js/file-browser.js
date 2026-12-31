import { api } from './api.js';
import { css, fmtSize, fmtDuration, esc, statusLabel, statusClass } from './util.js';

// «Файлы» — плитки как в hls-dl: кадр из видео, клик = выделить, двойной = открыть
// (папку войти, медиа посмотреть), кнопки плитки ⬇ ▶ ℹ ✕, «⬆ вверх», постранично.
const PAGE = 30; // плиток на страницу (иначе сотни <video> для кадров сразу)
const PAR = 3; // кадров одновременно
const VIDEO = /\.(mp4|m4v|mkv|webm|mov|ts|avi|mpg|mpeg)$/i;
// что браузер играет сам; .ts/.avi — нет (в hls-dl их ремуксит ffmpeg, здесь его нет)
const PLAYABLE = /\.(mp4|m4v|webm|mov|mkv)$/i;
const AUDIO = /\.(mp3|m4a|aac|flac|wav|ogg|m4b)$/i;
const IMG = /\.(jpe?g|png|gif|webp|bmp|avif|svg)$/i;
const TEXT = /\.(txt|md|nfo|srt|ass|ssa|vtt|log|json|csv|tsv|xml|yml|yaml|ini|conf|cfg|sh|bat|ps1|py|js|css|html?|sql)$/i;
const MAX_TEXT = 4e6; // байт; больше — только скачать
// книги: PDF открывает сам браузер (<iframe>), FB2 (часто в windows-1251, с картинками в <binary>) — парсер ниже,
// DJVU — библиотека DjVu.js (js/lib/djvu.js, GPL v2, чистый JS + WASM в воркере, грузится по требованию)
const BOOK = { pdf: /\.pdf$/i, fb2: /\.fb2$/i, djvu: /\.djvu?$/i };
const MAX_FB2 = 32e6;
const MAX_DJVU = 1e8;
export const kind = (name) => (PLAYABLE.test(name) ? 'video' : AUDIO.test(name) ? 'audio' : IMG.test(name) ? 'img' : TEXT.test(name) ? 'text' : BOOK.pdf.test(name) ? 'pdf' : BOOK.fb2.test(name) ? 'fb2' : BOOK.djvu.test(name) ? 'djvu' : null);
const bookIcon = (name) => (BOOK.pdf.test(name) ? '📕' : BOOK.fb2.test(name) ? '📖' : '📘');
// файл с сервера (куки same-origin — как у <video src> и ⬇) с проверкой размера
const fetchBuf = async (url, max) => {
  const r = await fetch(url);
  if (!r.ok) throw new Error(r.status);
  const buf = await r.arrayBuffer();
  if (buf.byteLength > max) throw new Error('big');
  return buf;
};
// DJVU: страницы — <img> из PNG (страница 600 dpi — 68 МБ raw), рендерятся воркером лениво по мере прокрутки
// и освобождаются, когда ушли за ±1,5 экрана. В шапке: масштаб −/+ и номер страницы.
async function showDjvu(d, body, url, head) {
  await new Promise((ok, no) => document.head.appendChild(Object.assign(document.createElement('script'), { src: '/js/lib/djvu.js', onload: ok, onerror: no })));
  const w = new DjVu.Worker();
  await w.createDocument(await fetchBuf(url, MAX_DJVU));
  const sizes = await w.doc.getPagesSizes().run();
  body.style.overflow = 'auto';
  body.innerHTML = `<div class="djvu">${sizes.map((s, i) => `<img data-p="${i + 1}" style="aspect-ratio:${s.width}/${s.height}">`).join('')}</div>`;
  const box = body.firstChild, imgs = [...box.children];
  head.querySelector('.x').insertAdjacentHTML('beforebegin', `<span class="djvu-nav"><button class="zm" data-z="0.8" title="меньше">−</button><span class="z">100%</span><button class="zm" data-z="1.25" title="больше">+</button><input type="number" min="1" max="${sizes.length}" value="1" title="страница"> / ${sizes.length}</span>`);
  const nav = head.querySelector('.djvu-nav'), pg = nav.querySelector('input');
  const load = (img) => { img.dataset.on = 1; w.doc.getPage(+img.dataset.p).createPngObjectUrl().run().then(({ url: u }) => { if (d.open && img.dataset.on) img.src = u; else URL.revokeObjectURL(u); }); };
  const unload = (img) => { delete img.dataset.on; if (img.src) { URL.revokeObjectURL(img.src); img.removeAttribute('src'); } };
  const io = new IntersectionObserver((ents) => ents.forEach((e) => (e.isIntersecting ? load(e.target) : unload(e.target))), { root: body, rootMargin: '150% 0px' });
  imgs.forEach((img) => io.observe(img));
  const cur = () => { const y = body.scrollTop + body.clientHeight / 2; return imgs.findIndex((img) => img.offsetTop <= y && y < img.offsetTop + img.offsetHeight); };
  let tick = 0;
  body.addEventListener('scroll', () => { if (!tick) tick = requestAnimationFrame(() => { tick = 0; const i = cur(); if (i >= 0) pg.value = i + 1; }); });
  pg.onchange = () => imgs[Math.min(Math.max(+pg.value || 1, 1), imgs.length) - 1].scrollIntoView({ block: 'start' });
  let z = 1;
  nav.querySelectorAll('.zm').forEach((b) => (b.onclick = () => { z = Math.min(Math.max(z * +b.dataset.z, 0.5), 4); box.style.width = z * 100 + '%'; nav.querySelector('.z').textContent = Math.round(z * 100) + '%'; }));
  d.addEventListener('close', () => { io.disconnect(); w.terminate(); imgs.forEach(unload); });
}
// FB2 → HTML: тело книги с разметкой, сноски (body name="notes") — в конец, ссылки #id работают внутри документа;
// <description> не показываем. Уровень заголовка = вложенность section.
function fb2(src) {
  const doc = new DOMParser().parseFromString(src, 'text/xml');
  if (doc.querySelector('parsererror')) throw new Error('xml');
  const XL = 'http://www.w3.org/1999/xlink';
  const bin = new Map([...doc.getElementsByTagName('binary')].map((b) => [b.id, `data:${b.getAttribute('content-type')};base64,${b.textContent.trim()}`]));
  const inline = { emphasis: 'em', strong: 'b', strikethrough: 's', sub: 'sub', sup: 'sup', code: 'code' };
  const inl = (n) => {
    if (n.nodeType === 3) return esc(n.data);
    const kids = () => [...n.childNodes].map(inl).join('');
    if (inline[n.localName]) return `<${inline[n.localName]}>${kids()}</${inline[n.localName]}>`;
    if (n.localName === 'image') { const s = bin.get(n.getAttributeNS(XL, 'href').slice(1)); return s ? `<img src="${s}" alt="">` : ''; }
    if (n.localName === 'a') { const h = n.getAttributeNS(XL, 'href'); return h ? `<a href="${esc(h)}">${kids()}</a>` : kids(); }
    return kids();
  };
  const block = (n, lvl) => {
    if (n.nodeType === 3) return n.data.trim() ? esc(n.data) : '';
    const t = n.localName, id = n.id ? ` id="${n.id}"` : '', kids = (l = lvl) => [...n.childNodes].map((c) => block(c, l)).join('');
    switch (t) {
      case 'p': case 'subtitle': case 'text-author': case 'date': return `<p class="${t}">${inl(n)}</p>`;
      case 'title': return `<h${Math.min(lvl + 1, 6)}${id}>${[...n.children].map((c) => esc(c.textContent.trim())).filter(Boolean).join('<br>')}</h${Math.min(lvl + 1, 6)}>`;
      case 'section': return `<section${id}>${kids(lvl + 1)}</section>`;
      case 'epigraph': case 'cite': case 'poem': return `<blockquote class="${t}"${id}>${kids()}</blockquote>`;
      case 'image': return inl(n);
      case 'stanza': return `<p class="stanza">${[...n.children].map(inl).join('<br>')}</p>`;
      case 'empty-lines': return '<br>'.repeat(+(n.getAttribute('n') || 1));
      case 'table': return `<table>${[...n.children].map((tr) => `<tr>${[...tr.children].map((td) => `<td>${[...td.childNodes].map((c) => block(c, lvl)).join('')}</td>`).join('')}</tr>`).join('')}</table>`;
      default: return kids();
    }
  };
  return [...doc.getElementsByTagName('body')].map((b) => `<article${b.getAttribute('name') ? ` class="${b.getAttribute('name')}"` : ''}>${[...b.childNodes].map((c) => block(c, 0)).join('')}</article>`).join('');
}
const fileUrl = (p) => '/file?path=' + encodeURIComponent(p);
const seedOf = (s) => [...s].reduce((a, c) => (a * 31 + c.charCodeAt(0)) >>> 0, 7);
const fmtDate = (ts) => (ts ? new Date(ts * 1000).toLocaleString() : '—');

// Кадр из видео силами браузера (<video> + canvas), без ffmpeg.
// Точка превью детерминирована именем файла — кадр не прыгает между визитами.
function frame(url, seed) {
  return new Promise((res) => {
    const v = document.createElement('video');
    v.muted = true;
    v.preload = 'metadata';
    v.src = url;
    const done = (r) => { clearTimeout(to); v.removeAttribute('src'); v.load(); res(r); };
    const to = setTimeout(() => done(null), 15000);
    v.onerror = () => done(null);
    v.onloadedmetadata = () => {
      const d = v.duration;
      if (!v.videoWidth || !isFinite(d) || d <= 0) return done(null); // аудио или битое
      v.currentTime = Math.min(d * (0.05 + (seed % 25) / 100), 600);
    };
    v.onseeked = () => {
      clearTimeout(to);
      const c = document.createElement('canvas');
      c.width = 320;
      c.height = Math.round((320 * v.videoHeight) / v.videoWidth) || 180;
      c.getContext('2d').drawImage(v, 0, 0, c.width, c.height);
      let out = null;
      try { out = c.toDataURL('image/jpeg', 0.7); } catch { /* tainted/closed */ }
      v.removeAttribute('src');
      v.load();
      res(out);
    };
  });
}

// разрешение и длительность — только метаданные
function probe(url) {
  return new Promise((res) => {
    const v = document.createElement('video');
    v.preload = 'metadata';
    v.src = url;
    const to = setTimeout(() => res(null), 10000);
    v.onloadedmetadata = () => { clearTimeout(to); const r = { w: v.videoWidth, h: v.videoHeight, d: v.duration }; v.removeAttribute('src'); v.load(); res(r); };
    v.onerror = () => { clearTimeout(to); res(null); };
  });
}

// Просмотр в диалоге (light DOM — общие стили dialog из index.html): видео / аудио / картинка / текст.
// Закрытие — ✕ или Esc; по фону не закрываем: в Safari тап по нативным контролам видео приходит
// как клик по dialog, да и плеер не должен гаситься от случайного клика.
// Поток из торрента: проверяем, что отдаётся (409 = файл не скачан, а торрент на паузе), и открываем
export async function playFile(hash, index, name, k) {
  const url = `/torrents/${encodeURIComponent(hash)}/stream/${index}`;
  const r = await fetch(url, { headers: { Range: 'bytes=0-0' } }).catch(() => null);
  if (!r || (!r.ok && r.status !== 206)) {
    alert(r?.status === 409 ? 'Файл не скачан, а торрент на паузе — запустите его' : 'Не удалось открыть поток');
    return;
  }
  viewer(url, name, k);
}

export function viewer(url, name, k) {
  const d = document.createElement('dialog');
  d.style.width = { video: 'min(1100px, 94vw)', img: 'min(1100px, 94vw)', pdf: 'min(1100px, 94vw)', text: 'min(860px, 94vw)', fb2: 'min(860px, 94vw)', djvu: 'min(1100px, 94vw)', audio: 'min(520px, 94vw)' }[k];
  d.innerHTML = `<header><h1></h1><button class="x" title="Закрыть (Esc)">✕</button></header><div class="dlg-body" style="padding:0;overflow:hidden"></div>`;
  d.querySelector('h1').textContent = name;
  d.querySelector('.x').onclick = () => d.close();
  const body = d.querySelector('.dlg-body');
  const fail = (msg) => { if (d.open) body.innerHTML = `<p class="fail">${msg}</p>`; };
  let m = null; // <video>/<audio>
  if (k === 'text') {
    body.style.padding = '16px 18px';
    body.innerHTML = '<pre class="doc">…</pre>';
    const pre = body.firstChild;
    fetchBuf(url, MAX_TEXT)
      .then((buf) => {
        // UTF-8; старые сабы/nfo часто в windows-1251
        let text;
        try { text = new TextDecoder('utf-8', { fatal: true }).decode(buf); } catch { text = new TextDecoder('windows-1251').decode(buf); }
        if (d.open) pre.textContent = text;
      })
      .catch((ex) => fail(ex.message === 'big' ? `Файл больше ${fmtSize(MAX_TEXT)} — откройте локально или скачайте кнопкой ⬇.` : 'Не удалось открыть файл — скачайте кнопкой ⬇.'));
  } else if (k === 'pdf') {
    body.innerHTML = `<iframe src="${esc(url)}" title="${esc(name)}"></iframe>`; // нативный просмотрщик, Range у /file и /stream есть
  } else if (k === 'djvu') {
    body.innerHTML = '<p class="fail">Открываю…</p>';
    showDjvu(d, body, url, d.querySelector('header'))
      .catch((ex) => fail(ex.message === 'big' ? `Файл больше ${fmtSize(MAX_DJVU)} — откройте локально или скачайте кнопкой ⬇.` : 'Библиотека DjVu.js не открыла файл — скачайте кнопкой ⬇.'));
  } else if (k === 'fb2') {
    body.style.padding = '16px 18px';
    body.innerHTML = '<article class="book">…</article>';
    const art = body.firstChild;
    fetchBuf(url, MAX_FB2)
      .then((buf) => {
        // кодировка — из XML-декларации (декларация — ASCII, читается даже в чужой кодировке)
        const enc = /encoding=["']?([\w-]+)/i.exec(new TextDecoder().decode(buf.slice(0, 200)))?.[1];
        let text;
        try { text = new TextDecoder(enc).decode(buf); } catch { text = new TextDecoder().decode(buf); }
        const html = fb2(text);
        if (d.open) art.innerHTML = html;
      })
      .catch((ex) => fail(ex.message === 'big' ? `Файл больше ${fmtSize(MAX_FB2)} — откройте локально или скачайте кнопкой ⬇.` : ex.message === 'xml' ? 'Это не FB2 (XML не разбирается) — скачайте кнопкой ⬇.' : 'Не удалось открыть файл — скачайте кнопкой ⬇.'));
  } else if (k === 'img') {
    body.style.padding = '12px';
    const img = new Image();
    img.alt = '';
    img.onerror = () => fail('Браузер не открыл картинку — скачайте кнопкой ⬇.');
    img.src = url;
    body.appendChild(img);
  } else {
    m = document.createElement(k);
    Object.assign(m, { controls: true, autoplay: true });
    m.playsInline = true;
    m.onerror = () => fail('Браузер не открыл файл (кодек или контейнер не поддерживается) — скачайте его кнопкой ⬇.');
    m.src = url;
    body.appendChild(m);
  }
  d.addEventListener('close', () => { if (m) { m.pause(); m.removeAttribute('src'); m.load(); } d.remove(); });
  document.body.appendChild(d);
  d.showModal();
}

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: flex; flex-direction: column; flex: 1; min-height: 0; padding: 12px; }
  [hidden] { display: none !important; }
  .top { display: flex; align-items: center; gap: 12px; margin-bottom: 10px; flex-shrink: 0; }
  .crumbs { color: var(--muted); }
  .crumbs a { color: var(--accent); cursor: pointer; text-decoration: none; }
  .crumbs .sep { margin: 0 6px; }
  ul.tiles {
    list-style: none; padding: 0; margin: 0; flex: 1; min-height: 0; overflow: auto;
    display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: 6px; align-content: start;
  }
  .tile {
    display: flex; flex-direction: column; align-items: center; gap: 6px; padding: 12px 6px 8px; border-radius: 10px;
    cursor: pointer; text-align: center; position: relative; border: 1px solid transparent; user-select: none;
  }
  .tile:hover { background: var(--panel2); border-color: #2e2e2e; }
  .tile.sel { background: #2a2a4a; border-color: var(--accent); }
  .tile.updir { border: 1px dashed #333; }
  .tile.updir .nm { color: var(--muted); }
  .th { width: 100%; aspect-ratio: 16 / 9; border-radius: 6px; background: var(--panel2); object-fit: cover; overflow: hidden; }
  img.th { display: block; background: #000; }
  .th.ic { display: flex; align-items: center; justify-content: center; font-size: 38px; line-height: 1; }
  .fdbadge { position: absolute; top: 15px; left: 11px; font-size: 13px; line-height: 1; padding: 3px 5px; border-radius: 6px; background: rgba(0,0,0,.6); pointer-events: none; }
  .nm { font-size: 12px; color: #ddd; line-height: 1.3; word-break: break-all; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
  .sz { color: #777; font-size: 11px; min-height: 15px; }
  /* админ: чье это — владелец на плитке и фильтр «по пользователю» справа от крошек */
  .own { font-size: 11px; color: var(--accent); line-height: 1.2; max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ownf { margin-left: auto; }
  .acts { display: flex; gap: 4px; opacity: 0; transition: opacity .15s; }
  .tile:hover .acts, .tile.sel .acts { opacity: 1; }
  .acts button, .acts a { height: 26px; padding: 0 8px; font-size: 12px; text-decoration: none; }
  .pager { display: flex; justify-content: center; align-items: center; gap: 12px; margin: 10px 0 0; color: var(--muted); flex-shrink: 0; }
  .empty { color: var(--muted); padding: 24px; text-align: center; }
  @media (hover: none) { .acts { opacity: 1; } }   /* тач: кнопки всегда видны */
  @media (max-width: 820px) {
    :host { padding: 8px; }
    ul.tiles { grid-template-columns: repeat(auto-fill, minmax(105px, 1fr)); gap: 4px; }
    .tile { padding: 8px 4px 6px; }
    .th.ic { font-size: 30px; }
    .acts { opacity: 1; }
  }
</style>
<div class="top"><div class="crumbs"></div><select class="ownf" hidden title="показать только файлы пользователя"></select></div>
<ul class="tiles"></ul>
<div class="pager" hidden><button class="pgp">← Назад</button><span class="pgt"></span><button class="pgn">Далее →</button></div>
<div class="empty" hidden>Каталог пуст</div>`;

class FileBrowser extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
    this.path = '';
    this.page = 0;
    this.entries = [];
    this.$('.pgp').onclick = () => this.go(-1);
    this.$('.pgn').onclick = () => this.go(1);
    this.$('.ownf').onchange = (e) => { this.user = e.target.value; this.page = 0; this.render(); };
  }
  $(s) { return this.shadowRoot.querySelector(s); }
  parent() { return this.path.split('/').slice(0, -1).join('/'); }

  async load(path = this.path) {
    path = path || '';
    if (path !== this.path) { this.page = 0; this.sel = null; }
    this.path = path;
    // крошки downloads/a/b
    const crumbs = this.$('.crumbs');
    crumbs.innerHTML = '<a data-p="" title="корень">⌂</a>'; // корень виртуальный: downloads/ — своё, shared/ — общее
    let acc = '';
    for (const part of path.split('/').filter(Boolean)) {
      acc = acc ? `${acc}/${part}` : part;
      crumbs.insertAdjacentHTML('beforeend', `<span class="sep">/</span><a data-p="${esc(acc)}">${esc(part)}</a>`);
    }
    crumbs.querySelectorAll('a').forEach((a) => { a.onclick = () => this.load(a.dataset.p); });
    let entries, err;
    try { entries = await api.files(path); } catch (e) { entries = []; err = e.message || String(e); }
    if (path !== this.path) return; // ушли в другую папку, пока грузилось
    this.entries = entries;
    this.err = err;
    // админ видит файлы всех: на плитках — владелец (e.owners с сервера), фильтр — список владельцев из торрентов
    const me = await api.me().catch(() => ({}));
    this.admin = me.role === 'admin';
    this.meName = me.name;
    const ownf = this.$('.ownf');
    ownf.hidden = !this.admin;
    if (this.admin) {
      const users = [...new Set((await api.torrents().catch(() => [])).map((t) => t.subscribers[0]))].sort((a, b) => a.localeCompare(b));
      ownf.innerHTML = '<option value="">Все пользователи</option>' + users.map((u) => `<option${u === this.user ? ' selected' : ''}>${esc(u)}</option>`).join('');
    }
    this.render();
  }

  go(d) { this.page += d; this.render(); }

  render() {
    const list = this.user ? this.entries.filter((e) => e.owners?.includes(this.user)) : this.entries;
    const pages = Math.max(1, Math.ceil(list.length / PAGE));
    this.page = Math.min(this.page, pages - 1);
    const ul = this.$('.tiles');
    ul.textContent = '';
    if (this.path) {
      // «⬆ вверх» — первая плитка: двойной клик — в родителя
      const up = document.createElement('li');
      up.className = 'tile updir';
      up.innerHTML = '<div class="th ic">⬆</div><span class="nm">вверх</span><span class="sz"></span><span class="acts"></span>';
      up.ondblclick = () => this.load(this.parent());
      up.onclick = () => this.select(up);
      ul.appendChild(up);
    }
    for (const e of list.slice(this.page * PAGE, (this.page + 1) * PAGE)) ul.appendChild(this.tile(e));
    // ошибка чтения (403 — нет прав на подпапку и т.п.) не должна выглядеть как «Каталог пуст»
    this.$('.empty').textContent = this.err ? `Не удалось прочитать каталог: ${this.err}` : this.user ? `Здесь ничего пользователя ${this.user}` : 'Каталог пуст';
    this.$('.empty').hidden = list.length > 0;
    this.$('.pager').hidden = pages <= 1;
    this.$('.pgt').textContent = `Стр. ${this.page + 1} из ${pages} · всего ${list.length}`;
    this.$('.pgp').disabled = this.page === 0;
    this.$('.pgn').disabled = this.page === pages - 1;
    this.loadFrames(ul);
  }

  tile(e) {
    const li = document.createElement('li');
    li.className = 'tile';
    li.title = e.name;
    const dir = e.is_dir, video = !dir && VIDEO.test(e.name), k = dir ? null : kind(e.name);
    const pic = dir ? e.preview : video ? e.path : null;
    const icon = dir ? '📁' : video ? '🎬' : AUDIO.test(e.name) ? '🎵' : IMG.test(e.name) ? '🖼' : TEXT.test(e.name) ? '📝' : (BOOK.pdf.test(e.name) || BOOK.fb2.test(e.name) || BOOK.djvu.test(e.name)) ? bookIcon(e.name) : '📄';
    const url = esc(fileUrl(e.path));
    // админ чужое не удаляет (как и в списке торрентов); файлы без владельца — можно
    const own = e.owners || [];
    const foreign = this.admin && own.length > 0 && !own.includes(this.meName);
    // общее и корень — только чтение (сервер тоже запретит); админ может везде
    const ro = !this.admin && (!this.path || this.path === 'shared' || this.path.startsWith('shared/'));
    li.innerHTML = `${pic ? `<div class="th" data-src="${esc(fileUrl(pic))}" data-seed="${seedOf(e.path)}"></div>` : `<div class="th ic">${icon}</div>`}
      ${dir && e.preview ? '<span class="fdbadge">📁</span>' : ''}
      <span class="nm">${esc(e.name)}</span><span class="sz">${dir ? '' : fmtSize(e.size)}</span>
      ${own.length ? `<span class="own" title="${esc(own.join(', '))}">👤 ${esc(own.slice(0, 2).join(', '))}${own.length > 2 ? ` +${own.length - 2}` : ''}</span>` : ''}
      <span class="acts">
        ${dir ? '' : `<a class="btn dl" href="${url}" download="${esc(e.name)}" title="скачать">⬇</a>${k ? '<button class="pv" title="просмотр">▶</button>' : ''}`}
        <button class="nfo" title="информация">ℹ</button>${foreign || ro ? '' : '<button class="rm" title="удалить">✕</button>'}
      </span>`;
    const open = () => (dir ? this.load(e.path) : k ? viewer(fileUrl(e.path), e.name, k) : li.querySelector('.dl')?.click());
    // клик — выделить (одну), двойной — открыть; клики по кнопкам плитки не считаются
    li.onclick = (ev) => { if (!ev.target.closest('.acts')) this.select(li); };
    li.ondblclick = (ev) => { if (!ev.target.closest('.acts')) open(); };
    for (const sel of ['.dl', '.pv']) li.querySelector(sel)?.addEventListener('click', (ev) => ev.stopPropagation());
    li.querySelector('.pv')?.addEventListener('click', () => viewer(fileUrl(e.path), e.name, k));
    li.querySelector('.nfo').onclick = (ev) => { ev.stopPropagation(); this.info(e); };
    const rm = li.querySelector('.rm');
    if (rm) rm.onclick = async (ev) => {
      ev.stopPropagation();
      if (!confirm(`Удалить «${e.name}»${dir ? ' со всем содержимым' : ''}?`)) return;
      try { await api.deleteFile(e.path); this.load(); } catch (ex) { alert(ex.message); }
    };
    return li;
  }

  select(li) { this.$('.tiles').querySelectorAll('.tile').forEach((x) => x.classList.toggle('sel', x === li)); }

  // кадры — очередь сверху вниз, не больше PAR одновременно; при новом списке очередь прежнего забывается
  async loadFrames(box) {
    const items = [...box.querySelectorAll('.th[data-src]')];
    const tok = this._tok = (this._tok || 0) + 1;
    let i = 0;
    const worker = async () => {
      while (tok === this._tok && i < items.length) {
        const el = items[i++];
        const img = await frame(el.dataset.src, +el.dataset.seed);
        if (tok !== this._tok || !el.isConnected) continue;
        el.outerHTML = img ? `<img class="th" alt="" src="${img}">` : '<div class="th ic">🎬</div>';
      }
    };
    await Promise.all(Array.from({ length: PAR }, worker));
  }

  // информация: имя/размер/даты, для видео — разрешение и длительность, «откуда» — торрент с таким именем в пути
  async info(e) {
    const dir = e.is_dir, k = dir ? null : kind(e.name);
    const d = document.createElement('dialog');
    d.style.width = 'min(600px, 94vw)';
    d.innerHTML = `<header><h1>Информация</h1></header><div class="dlg-body"><div class="info-grid"></div></div>
      <div class="dlg-foot"><button class="primary">Закрыть</button></div>`;
    const grid = d.querySelector('.info-grid');
    // пара «ключ / значение» — две ячейки сетки (без обёртки, иначе сетка ломается)
    const row = (k, v = '…', node = null) => {
      grid.insertAdjacentHTML('beforeend', `<span class="k">${esc(k)}</span><span class="v"></span>`);
      const val = grid.lastElementChild;
      if (node) val.appendChild(node); else val.textContent = v;
      return val;
    };
    row('Имя', e.name);
    row('Папка', 'downloads/' + (dir ? e.path : this.path));
    row('Тип', dir ? 'каталог' : (e.name.split('.').pop() || '?').toUpperCase());
    if (!dir) row('Размер', fmtSize(e.size));
    row('Изменён', fmtDate(e.modified));
    if (!dir && (k === 'video' || k === 'audio')) {
      probe(fileUrl(e.path)).then((p) => {
        if (!d.open) return;
        // у <audio> videoWidth = 0
        row(p && p.w ? 'Видео' : 'Аудио', p ? `${p.w ? `${p.w}×${p.h} · ` : ''}${fmtDuration(p.d)}` : '—');
      });
    }
    const torrentVal = row('Торрент');
    d.querySelector('.dlg-foot button').onclick = () => d.close();
    d.addEventListener('close', () => d.remove());
    d.addEventListener('click', (ev) => { if (ev.target === d) d.close(); });
    document.body.appendChild(d);
    d.showModal();
    // «откуда»: торрент, чьё имя — сегмент пути к файлу
    try {
      const t = (await api.torrents()).find((x) => e.path === x.name || e.path.startsWith(x.name + '/') || e.path.includes(`/${x.name}/`));
      if (!d.open) return;
      if (!t) { torrentVal.textContent = 'не найден среди ваших торрентов'; return; }
      torrentVal.textContent = `${t.name}${t.category ? ` · ${t.category}` : ''} · ${statusLabel(t)}`;
      const hosts = [...new Set(t.trackers.map((u) => { try { return new URL(u).hostname; } catch { return u; } }))];
      if (hosts.length) row('Трекеры', hosts.join(', '));
      const b = Object.assign(document.createElement('button'), { textContent: 'Показать в списке', className: 'primary' });
      b.onclick = () => { d.close(); document.dispatchEvent(new CustomEvent('show-torrent', { detail: { hash: t.hash } })); };
      row('Действие', '', b);
    } catch { torrentVal.textContent = '—'; }
  }
}
customElements.define('file-browser', FileBrowser);
