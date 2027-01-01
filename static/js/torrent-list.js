import { api } from './api.js';
import { css, limitsDialog, copyText, download, esc } from './util.js';
import { showMenu, askList, formDialog, toast } from './ctxmenu.js';
import { playFile, kind } from './file-browser.js';
import { COLS, DEFAULT_COLS, hostOf } from './torrent-row.js';
import { statusMatch, newCategoryDialog, catLabel } from './sidebar.js';
import './torrent-row.js';

const COLS_KEY = 'ts.cols';
const loadCols = () => {
  try {
    const v = JSON.parse(localStorage.getItem(COLS_KEY));
    if (Array.isArray(v) && v.length) return v.filter((k) => COLS[k]);
  } catch { /* нет */ }
  return DEFAULT_COLS;
};

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  .toolbar { display: flex; gap: 8px; margin: 8px 12px 4px; align-items: center; }
  #search { width: 280px; }
  @media (max-width: 820px) {
    .toolbar { margin: 8px 8px 4px; gap: 6px; flex-wrap: wrap; }
    #search { flex: 1 1 100%; width: auto; min-width: 0; }
    .tablewrap { margin: 0 8px 8px; }
  }
  label.regex { color: var(--muted); font-size: 12px; display: flex; gap: 4px; align-items: center; }
  .cnt { color: var(--muted); }
  .tablewrap { flex: 1; min-height: 0; overflow: auto; margin: 0 12px 8px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--panel); }
  thead th { position: sticky; top: 0; background: var(--panel); cursor: pointer; z-index: 1; }
  thead th:nth-last-child(1) { cursor: default; }
  thead th .arrow { font-size: 10px; color: var(--accent); }
  th.num { text-align: right; }
  th.chk { width: 28px; cursor: default; }
  .empty { padding: 40px; }
  tr.grp td { background: var(--panel2); color: var(--accent); font-weight: 600; padding: 7px 10px; border-top: 1px solid var(--border); cursor: pointer; user-select: none; }
  tr.grp .cnt { color: var(--muted); font-weight: 400; margin-left: 8px; }
</style>
<div class="toolbar">
  <input id="search" type="search" placeholder="Фильтр торрентов…">
  <label class="regex"><input type="checkbox" id="regex"> regex</label>
  <span class="cnt"></span>
  <span class="grow"></span>
  <button id="cols" title="Показать/скрыть колонки (или ПКМ по заголовку)">☰ Колонки</button>
</div>
<div class="tablewrap">
  <table>
    <thead><tr id="head"></tr></thead>
    <tbody></tbody>
  </table>
  <div class="empty" hidden>Нет торрентов по этому фильтру. Добавьте magnet или .torrent выше.</div>
</div>`;

class TorrentList extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
    this.cols = loadCols();
    this.filter = { status: 'all', category: null, tag: null, tracker: null };
    this.sortKey = 'added';
    this.sortDir = -1;
    this.timer = null;
    this.lastList = [];
    this.sel = new Set();
    this.cur = null;
    this.$ = (s) => this.shadowRoot.querySelector(s);
    this.$('#search').oninput = () => this.render();
    this.$('#regex').onchange = () => this.render();
    this.$('#cols').onclick = (e) => this.colsMenu(e.clientX, e.clientY);
    this.$('#head').addEventListener('contextmenu', (e) => { e.preventDefault(); this.colsMenu(e.clientX, e.clientY); });
    this.$('#head').addEventListener('click', (e) => {
      const th = e.target.closest('th[data-key]');
      if (!th) return;
      const key = th.dataset.key;
      if (this.sortKey === key) this.sortDir *= -1;
      else { this.sortKey = key; this.sortDir = COLS[key].num ? -1 : 1; }
      this.renderHead();
      this.render();
    });
    document.addEventListener('row-check', (e) => this.toggle(e.detail.hash, e.detail.on));
    // из «Файлов» (ℹ → «Показать в списке»): выделить строку, открыть панель деталей
    document.addEventListener('show-torrent', (e) => this.show(e.detail.hash));
    document.addEventListener('row-action', (e) => this.action([e.detail.hash], e.detail.action));
    document.addEventListener('selection-action', (e) => {
      const h = [...this.sel];
      if (!h.length && this.cur) h.push(this.cur);
      if (!h.length) { alert('Ничего не выбрано'); return; }
      this.action(h, e.detail.action);
    });
  }

  setFilter(f) { this.filter = f; this.render(); }

  start() {
    this.stop();
    this.refresh();
    this.timer = setInterval(() => this.refresh(), 2000);
  }
  stop() {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }
  disconnectedCallback() { this.stop(); }

  async refresh() {
    try {
      this.admin = (await api.me()).role === 'admin'; // админ видит торренты всех пользователей, группами по владельцу
      const list = await api.torrents();
      this.lastList = list;
      document.dispatchEvent(new CustomEvent('torrents-updated', { detail: { list } }));
      this.render();
    } catch { /* 401 обработан в api.js */ }
  }

  // --- фильтр и сортировка ---

  search() { return this.$('#search').value.trim(); }

  match(t) {
    const f = this.filter;
    if (!statusMatch(t, f.status)) return false;
    if (f.category === '') { if (t.category) return false; }
    else if (f.category && !(t.category === f.category || t.category?.startsWith(f.category + '/'))) return false;
    if (f.tag === '') { if (t.tags.length) return false; }
    else if (f.tag && !t.tags.includes(f.tag)) return false;
    if (f.tracker === '') { if (t.trackers.length) return false; }
    else if (f.tracker && !t.trackers.some((u) => hostOf(u) === f.tracker)) return false;
    const q = this.search();
    if (q) {
      if (this.$('#regex').checked) { try { return new RegExp(q, 'i').test(t.name); } catch { return true; } }
      return t.name.toLowerCase().includes(q.toLowerCase());
    }
    return true;
  }

  rows() {
    const key = this.sortKey, dir = this.sortDir, get = COLS[key].get;
    return this.lastList.filter((t) => this.match(t)).sort((a, b) => {
      const va = get(a), vb = get(b);
      return ((va > vb) - (va < vb)) * dir;
    });
  }

  // --- рендер ---

  renderHead() {
    const head = this.$('#head');
    head.innerHTML = '';
    const thAll = document.createElement('th');
    thAll.className = 'chk';
    const all = document.createElement('input');
    all.type = 'checkbox';
    all.title = 'Выбрать все';
    all.onchange = () => this.selectAll(all.checked);
    thAll.appendChild(all);
    head.appendChild(thAll);
    for (const key of this.cols) {
      const th = document.createElement('th');
      th.textContent = COLS[key].label;
      th.dataset.key = key;
      if (COLS[key].num) th.className = 'num';
      if (key === this.sortKey) th.innerHTML += ` <span class="arrow">${this.sortDir > 0 ? '▲' : '▼'}</span>`;
      head.appendChild(th);
    }
    head.appendChild(document.createElement('th'));
  }

  render() {
    const rows = this.rows();
    this.$('.cnt').textContent = `${rows.length} из ${this.lastList.length}`;
    this.$('.empty').hidden = rows.length > 0;
    const tbody = this.$('tbody');
    // иерархия: «Мои» и «Расшаренные» у всех; админу сверх того — прочие пользователи по владельцу.
    // Заголовок группы сворачивается кликом. appendChild переставляет готовые строки в порядок сортировки.
    const groups = new Map();
    for (const t of rows) {
      const g = t.mine ? 'Мои' : t.shared ? 'Расшаренные' : `👤 ${t.subscribers[0] || ''}`;
      if (!groups.has(g)) groups.set(g, []);
      groups.get(g).push(t);
    }
    const order = (g) => (g === 'Мои' ? 0 : g === 'Расшаренные' ? 1 : 2);
    const seen = new Set(), seenGroups = new Set();
    for (const [group, list] of [...groups].sort((a, b) => order(a[0]) - order(b[0]) || a[0].localeCompare(b[0]))) {
      seenGroups.add(group);
      let tr = tbody.querySelector(`tr.grp[data-g="${CSS.escape(group)}"]`);
      if (!tr) {
        tr = document.createElement('tr');
        tr.className = 'grp';
        tr.dataset.g = group;
        tr.onclick = () => { tr.classList.toggle('closed'); this.render(); };
      }
      const closed = tr.classList.contains('closed');
      tr.innerHTML = `<td colspan="${this.cols.length + 2}" title="свернуть/развернуть">${closed ? '▸' : '▾'} ${esc(group)}<span class="cnt">${list.length}</span></td>`;
      tbody.appendChild(tr);
      if (closed) continue;
      for (const t of list) {
        seen.add(t.hash);
        let row = tbody.querySelector(`torrent-row[hash="${CSS.escape(t.hash)}"]`);
        if (!row) {
          row = document.createElement('torrent-row');
          row.setAttribute('hash', t.hash);
          row.cols = this.cols;
          row.addEventListener('click', (e) => this.rowClick(e, t.hash));
          row.addEventListener('contextmenu', (e) => { e.preventDefault(); this.rowMenu(e, t.hash); });
        }
        row.cols = this.cols;
        row.data = t;
        row.selected = this.sel.has(t.hash);
        row.current = this.cur === t.hash;
        tbody.appendChild(row);
      }
    }
    tbody.querySelectorAll('tr.grp').forEach((r) => { if (!seenGroups.has(r.dataset.g)) r.remove(); });
    tbody.querySelectorAll('torrent-row').forEach((r) => { if (!seen.has(r.getAttribute('hash'))) r.remove(); });
    // удалённые из списка — убрать из выделения
    for (const h of [...this.sel]) if (!this.lastList.some((t) => t.hash === h)) this.sel.delete(h);
  }

  // --- выделение ---

  show(hash) {
    this.sel = new Set([hash]);
    this.cur = hash;
    this.render();
    this.$(`torrent-row[hash="${CSS.escape(hash)}"]`)?.scrollIntoView({ block: 'center' });
    document.dispatchEvent(new CustomEvent('torrent-selected', { detail: { hash } }));
  }

  rowClick(e, hash) {
    if (e.target.closest('.chk, .actions')) return;
    const order = this.rows().map((t) => t.hash);
    if (e.shiftKey && this.cur) {
      const [a, b] = [order.indexOf(this.cur), order.indexOf(hash)].sort((x, y) => x - y);
      for (const h of order.slice(a, b + 1)) this.sel.add(h);
    } else if (e.ctrlKey || e.metaKey) {
      this.sel.has(hash) ? this.sel.delete(hash) : this.sel.add(hash);
    } else {
      this.sel.clear();
      this.sel.add(hash);
    }
    this.cur = hash;
    document.dispatchEvent(new CustomEvent('torrent-selected', { detail: { hash } }));
    this.render();
  }

  toggle(hash, on) {
    on ? this.sel.add(hash) : this.sel.delete(hash);
    this.render();
  }

  selectAll(on) {
    this.sel = on ? new Set(this.rows().map((t) => t.hash)) : new Set();
    this.render();
  }

  // --- действия ---

  async run(hashes, fn) {
    for (const h of hashes) {
      try { await fn(h); } catch (ex) { alert(ex.message); break; }
    }
    this.refresh();
  }

  async action(hashes, action) {
    hashes = hashes.filter((h) => this.lastList.find((t) => t.hash === h)?.mine !== false); // чужие (админ смотрит) не трогаем
    if (!hashes.length) return;
    if (action === 'pause') return this.run(hashes, (h) => api.pause(h));
    if (action === 'resume') return this.run(hashes, (h) => api.resume(h));
    if (action === 'force') return this.run(hashes, (h) => api.resume(h, true)); // вне очереди
    if (action === 'delete') {
      const names = hashes.map((h) => this.lastList.find((t) => t.hash === h)?.name).filter(Boolean);
      if (!confirm(hashes.length === 1 ? `Удалить «${names[0] || hashes[0]}»?` : `Удалить ${hashes.length} торрентов?`)) return;
      const df = confirm('Стереть файлы с диска?\nОК — да\nОтмена — оставить файлы');
      return this.run(hashes, (h) => api.deleteTorrent(h, df));
    }
  }

  rowMenu(e, hash) {
    const t = this.lastList.find((x) => x.hash === hash);
    if (!t) return;
    const hashes = this.sel.has(hash) ? [...this.sel] : [hash];
    const many = hashes.length > 1;
    const one = async (fn) => this.run(hashes, fn);
    const paused = t.user_paused || t.status === 'paused' || t.status === 'queued';
    showMenu(e.clientX, e.clientY, [
      // чужой торрент (админ смотрит) — только чтение: копирование, экспорт, папка, воспроизведение
      ...(t.mine === false ? [] : [
      { label: many ? `Старт (${hashes.length})` : 'Старт', action: () => one((h) => api.resume(h)), disabled: !paused && !many },
      { label: many ? `Стоп (${hashes.length})` : 'Стоп', action: () => one((h) => api.pause(h)), disabled: paused && !many },
      { label: 'Удалить…', action: () => this.action(hashes, 'delete') },
      { sep: true },
      { label: 'Категория…', action: () => this.setCategory(hashes, t) },
      { label: 'Теги…', action: () => this.setTags(hashes, t) },
      { label: 'Лимиты раздачи…', action: async () => {
        const lim = await limitsDialog(t.limits);
        if (lim === undefined) return;
        await one((h) => api.setLimits(h, lim));
      } },
      { label: 'Лимит скорости…', action: () => this.setSpeed(hashes, t) },
      { label: t.shared ? 'Убрать из общих' : 'Расшарить всем', disabled: many, action: () => api.shareTorrent(hash, !t.shared).then(() => this.refresh()).catch((ex) => alert(ex.message)) }, // файлы переезжают в shared/ и обратно
      { label: 'Очередь ▸', action: (ev) => showMenu(ev?.clientX || e.clientX + 100, ev?.clientY || e.clientY, [
        { label: 'Выше всех', action: () => one((h) => api.setPriority(h, 'top')) },
        { label: 'Выше', action: () => one((h) => api.setPriority(h, 'up')) },
        { label: 'Ниже', action: () => one((h) => api.setPriority(h, 'down')) },
        { label: 'Ниже всех', action: () => one((h) => api.setPriority(h, 'bottom')) },
      ]) },
      { sep: true },
      ]),
      { label: 'Копировать ▸', action: () => showMenu(e.clientX + 100, e.clientY, [
        { label: 'Имя', action: () => copyText(t.name) },
        { label: 'InfoHash', action: () => copyText(t.hash) },
        { label: 'Magnet-ссылка', action: () => copyText(t.magnet_uri) },
        { label: 'Путь сохранения', action: () => copyText(t.save_path) },
        { label: 'Трекеры (все)', action: () => copyText(t.trackers.join('\n')) },
      ]) },
      { label: 'Экспорт .torrent', disabled: many, action: async () => {
        try { const r = await api.exportTorrent(hash); download(await r.blob(), `${t.name}.torrent`); } catch (ex) { alert(ex.message); }
      } },
      { label: 'Открыть папку', disabled: many, action: () => document.dispatchEvent(new CustomEvent('nav', { detail: { view: 'files', path: t.folder } })) },
      { label: '▶ Воспроизвести', disabled: many, action: () => this.play(hash) },
    ]);
  }

  // смотреть/слушать прямо из торрента: самый крупный видеофайл (нет видео — аудио)
  async play(hash) {
    try {
      const files = (await api.torrentFiles(hash)).filter((f) => f.priority && kind(f.name));
      const k = files.some((f) => kind(f.name) === 'video') ? 'video' : 'audio';
      const f = files.filter((x) => kind(x.name) === k).sort((a, b) => b.size - a.size)[0];
      if (!f) { toast('В торренте нет видео или аудио'); return; }
      await playFile(hash, f.index, f.name.split('/').pop(), k);
    } catch (ex) { alert(ex.message); }
  }

  async setCategory(hashes, t) {
    const NEW = '__new';
    const cats = (await api.categories().catch(() => [])).map((c) => [c.name, catLabel(c.name)]); // [[значение, подпись с отступом]]
    if (t.category && !cats.some(([n]) => n === t.category)) cats.push([t.category, catLabel(t.category)]); // категория чужого торрента, расшаренного нам
    const v = await formDialog(hashes.length > 1 ? `Категория для ${hashes.length} торрентов` : 'Категория', [
      { name: 'category', label: 'Категория', type: 'select', value: t.category || '', options: [['', '— без категории —'], ...cats, [NEW, '+ новая…']], hint: 'файлы завершённых торрентов переместятся' },
    ]);
    if (v === null) return;
    if (v.category === NEW) {
      const path = await newCategoryDialog().catch((ex) => alert(ex.message));
      if (!path) return;
      v.category = path;
    }
    await this.run(hashes, (h) => api.setCategory(h, v.category));
    document.dispatchEvent(new CustomEvent('torrents-changed'));
  }

  async setTags(hashes, t) {
    const tags = await askList(hashes.length > 1 ? `Теги для ${hashes.length} торрентов (через запятую)` : 'Теги (через запятую)', t.tags);
    if (tags === null) return;
    await this.run(hashes, (h) => api.setTags(h, tags));
    document.dispatchEvent(new CustomEvent('torrents-changed'));
  }

  async setSpeed(hashes, t) {
    const v = await formDialog('Лимит скорости', [
      { name: 'dl', label: '↓ КБ/с (0 = без лимита)', type: 'number', value: Math.round((t.down_limit || 0) / 1024), min: 0 },
      { name: 'up', label: '↑ КБ/с (0 = без лимита)', type: 'number', value: Math.round((t.up_limit || 0) / 1024), min: 0 },
      { name: 'restart', label: 'Применить сейчас', type: 'check', value: true, hint: 'librqbit меняет лимит только при запуске: сейчас = перезапуск с проверкой файлов' },
    ]);
    if (v === null) return;
    await this.run(hashes, (h) => api.setSpeed(h, (v.dl || 0) * 1024, (v.up || 0) * 1024, !!v.restart));
  }

  colsMenu(x, y) {
    showMenu(x, y, Object.keys(COLS).map((k) => ({
      label: COLS[k].label,
      checked: this.cols.includes(k),
      action: () => {
        this.cols = this.cols.includes(k) ? this.cols.filter((c) => c !== k) : [...this.cols, k];
        if (!this.cols.length) this.cols = ['name'];
        localStorage.setItem(COLS_KEY, JSON.stringify(this.cols));
        this.renderHead();
        this.render();
      },
    })));
  }

  connectedCallback() { this.renderHead(); }
}
customElements.define('torrent-list', TorrentList);
