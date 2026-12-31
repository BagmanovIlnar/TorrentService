import { api } from './api.js';
import { css, fmtSize, fmtSpeed, fmtEta, fmtDuration, fmtDate, esc, copyText, limitsDialog, download } from './util.js';
import { formDialog, askList, showMenu } from './ctxmenu.js';
import { hostOf } from './torrent-row.js';
import { playFile, kind } from './file-browser.js';

const TABS = [['general', 'Общие'], ['trackers', 'Трекеры'], ['peers', 'Пиры'], ['files', 'Файлы']];
const limitsText = (l) => {
  const parts = [l.ratio ? `ратио ${l.ratio}` : '', l.minutes ? `${l.minutes} мин` : '', l.inactive_minutes ? `${l.inactive_minutes} мин без отдачи` : ''].filter(Boolean);
  return parts.length ? `${parts.join(' · ')} → ${l.action === 'remove' ? 'удалить с файлами' : 'пауза'}` : 'нет';
};

const TRACKER_STATUS = { 0: 'отключён', 1: 'не опрашивался', 2: 'работает', 3: 'обновляется', 4: 'не работает', 5: 'ошибка трекера', 6: 'недоступен' };

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: flex; flex-direction: column; height: 320px; flex-shrink: 0; border-top: 1px solid var(--border); background: var(--panel); }
  :host([hidden]) { display: none; }
  .head { display: flex; align-items: center; gap: 4px; padding: 4px 12px; border-bottom: 1px solid var(--border); }
  .head .name { font-weight: 600; margin-right: 10px; max-width: 40%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .head button[data-tab] { background: none; border: 0; color: var(--muted); padding: 5px 10px; border-radius: var(--radius); }
  .head button[data-tab] { color: #ccc; }
  .head button[data-tab].active { background: var(--accent); color: #fff; }
  .head button[data-tab]:hover { background: var(--panel2); color: #fff; }
  .body { flex: 1; min-height: 0; overflow: auto; padding: 10px 14px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(340px, 1fr)); gap: 4px 28px; }
  .kv { display: grid; grid-template-columns: 150px 1fr; gap: 8px; padding: 2px 0; }
  .kv .k { color: var(--muted); }
  .kv .v { word-break: break-all; }
  .v .link { margin-left: 6px; }
  .acts { display: flex; gap: 6px; flex-wrap: wrap; margin-top: 10px; }
  .add { display: flex; gap: 6px; margin: 6px 0; }
  .add input { flex: 1; }
  td.r { text-align: right; }
  @media (max-width: 820px) {
    :host { position: absolute; left: 0; right: 0; bottom: 0; height: 60vh; z-index: 5; border: 1px solid var(--border); border-radius: var(--radius) var(--radius) 0 0; box-shadow: 0 -8px 24px rgba(0,0,0,.5); }
    .head { flex-wrap: wrap; padding: 4px 8px; }
    .head .name { max-width: none; flex: 1; min-width: 0; }
    .head button[data-tab] { padding: 0 8px; height: var(--ctl); }
    .body { padding: 8px 10px; }
    .grid { grid-template-columns: minmax(240px, 1fr); }
    .kv { grid-template-columns: 110px 1fr; }
  }
</style>
<div class="head"><span class="name"></span></div>
<div class="body"></div>`;

class TorrentDetails extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.appendChild(tpl.content.cloneNode(true));
    this.$ = (s) => root.querySelector(s);
    this.head = this.$('.head');
    for (const [k, label] of TABS) {
      const b = Object.assign(document.createElement('button'), { textContent: label });
      b.dataset.tab = k;
      b.onclick = () => { this.tab = k; this.renderHead(); this.load(); };
      this.head.appendChild(b);
    }
    this.head.appendChild(Object.assign(document.createElement('button'), { textContent: '×', className: 'icon', title: 'Закрыть', onclick: () => this.close() }));
    document.addEventListener('torrent-selected', (e) => { this.hash = e.detail.hash; this.open(); });
  }

  get tab() { return this._tab || 'general'; }
  set tab(t) { this._tab = t; }

  open() {
    this.hidden = false;
    this.renderHead();
    this.load();
    clearInterval(this.timer);
    this.timer = setInterval(() => this.load(), 2000);
  }
  close() {
    this.hidden = true;
    clearInterval(this.timer);
    this.timer = null;
  }

  renderHead() {
    this.$('.name').textContent = this.info?.name || '';
    this.head.querySelectorAll('button[data-tab]').forEach((b) => b.classList.toggle('active', b.dataset.tab === this.tab));
  }

  async load() {
    if (this.hidden || !this.hash) return;
    const h = this.hash, tab = this.tab;
    try {
      const [info, extra] = await Promise.all([
        api.torrent(h),
        tab === 'trackers' ? api.trackers(h) : tab === 'peers' ? api.peers(h) : tab === 'files' ? api.torrentFiles(h) : null,
      ]);
      if (h !== this.hash) return;
      this.info = info;
      this.extra = this.extra || {};
      this.extra[tab] = extra;
      this.renderHead();
      if (tab === this.tab) this.render();
    } catch { /* торрент удалён/401 */ }
  }

  kv(k, v) { return `<div class="kv"><span class="k">${k}</span><span class="v">${v ?? '—'}</span></div>`; }
  link(label, text) { return `<button class="link v" data-copy="${esc(text)}">${label}</button>`; }

  render() {
    const t = this.info, body = this.$('.body');
    if (!t) return;
    const copy = (e) => { const b = e.target.closest('[data-copy]'); if (b) copyText(b.dataset.copy); };
    body.onclick = (e) => {
      copy(e);
      const b = e.target.closest('[data-act]');
      if (b) this.act(b.dataset.act);
    };
    if (this.tab === 'general') {
      const limits = t.limits;
      body.innerHTML = `<div class="grid">
        <div><h3>Передача</h3>
          ${this.kv('Время', `${fmtDuration(t.time_active)} (осталось ${t.progress >= 1 ? '—' : fmtEta(t.eta_sec)}, сидирование ${fmtDuration(t.seeding_time)})`)}
          ${this.kv('↓ скорость', `${fmtSpeed(t.down_speed)} (средн. ${fmtSpeed(t.dl_speed_avg)})`)}
          ${this.kv('↑ скорость', `${fmtSpeed(t.up_speed)} (средн. ${fmtSpeed(t.up_speed_avg)})`)}
          ${this.kv('Соединения', `${t.peers} пиров (${t.seeders} сидов)`)}
          ${this.kv('Лимиты скорости', `↓ ${t.down_limit ? fmtSpeed(t.down_limit) : '∞'} · ↑ ${t.up_limit ? fmtSpeed(t.up_limit) : '∞'}`)}
          ${this.kv('Лимиты раздачи', limitsText(limits))}
          ${this.kv('Впустую', fmtSize(t.wasted))}
          ${this.kv('Куски', `${t.pieces_have} / ${t.pieces_num} · размер ${fmtSize(t.piece_size)}`)}
          ${this.kv('Прогресс', `${(t.progress * 100).toFixed(2)}% · скачано ${fmtSize(t.downloaded)} / ${fmtSize(t.size)} · отдано ${fmtSize(t.uploaded)}`)}
        </div>
        <div><h3>Время</h3>
          ${this.kv('Добавлен', fmtDate(t.added_at))}
          ${this.kv('Завершён', t.completed_at ? fmtDate(t.completed_at) : '—')}
          ${this.kv('Последняя активность', '—')}
          ${this.kv('В очереди', t.priority || '—')}
          <h3>Информация</h3>
          ${this.kv('Размер', `${fmtSize(t.size)} · файлов: ${t.num_files || '—'}`)}
          ${this.kv('Категория', esc(t.category || '—'))}
          ${this.kv('Теги', t.tags.map((x) => `<span class="chip tag">${esc(x)}</span>`).join(' ') || '—')}
          ${this.kv('Подписчики', esc(t.subscribers.join(', ')))}
          ${this.kv('InfoHash v1', `${t.hash} ${this.link('копировать', t.hash)}`)}
          ${this.kv('Magnet', this.link('копировать', t.magnet_uri))}
          ${this.kv('Комментарий', t.comment ? esc(t.comment) : '—')}
          ${this.kv('Создан', [t.created_by ? esc(t.created_by) : '', t.creation_date ? fmtDate(t.creation_date) : ''].filter(Boolean).join(' · ') || '—')}
          ${this.kv('Приватный', t.private ? 'да' : 'нет')}
          ${this.kv('Путь сохранения', `<span class="mono">${esc(t.save_path)}</span>`)}
          ${this.kv('Трекеры', t.trackers.length ? `${hostOf(t.trackers[0])} (+${t.trackers.length - 1})` : 'нет')}
        </div></div>
        <div class="acts">
          <button data-act="category">Категория…</button>
          <button data-act="tags">Теги…</button>
          <button data-act="limits">Лимиты раздачи…</button>
          <button data-act="speed">Лимит скорости…</button>
          <button data-act="export">Экспорт .torrent</button>
          <button data-act="pause">${(t.user_paused || t.status === 'paused' || t.status === 'queued') ? '▶ Старт' : '⏸ Стоп'}</button>
        </div>`;
    } else if (this.tab === 'trackers') {
      const rows = this.extra?.trackers || [];
      body.innerHTML = `<div class="add"><input id="tr" type="text" placeholder="https://tracker.example.com/announce"><button data-act="addtracker">Добавить</button></div>
        <p class="muted" style="margin:0 0 8px">librqbit не меняет трекеры на лету: изменение перезапускает торрент (проверка файлов в фоне)</p>
        <table><thead><tr><th>URL</th><th>Статус</th><th>Уровень</th><th>Сообщение</th><th></th></tr></thead><tbody>
        ${rows.map((r) => `<tr><td class="mono">${esc(r.url)}</td><td>${TRACKER_STATUS[r.status] ?? r.status}</td><td>${r.tier}</td><td class="muted">${esc(r.msg)}</td>
          <td>${r.url.startsWith('**') ? '' : `<button class="link" data-del="${esc(r.url)}">удалить</button>`}</td></tr>`).join('')}</tbody></table>`;
      body.querySelector('[data-act=addtracker]').onclick = async () => {
        const urls = body.querySelector('#tr').value.split(/[\s,]+/).map((s) => s.trim()).filter(Boolean);
        if (!urls.length) return;
        try { await api.addTrackers(this.hash, urls); this.load(); } catch (ex) { alert(ex.message); }
      };
      body.querySelectorAll('[data-del]').forEach((b) => (b.onclick = async () => {
        try { await api.removeTrackers(this.hash, [b.dataset.del]); this.load(); } catch (ex) { alert(ex.message); }
      }));
    } else if (this.tab === 'peers') {
      const peers = Object.values(this.extra?.peers?.peers || {}).sort((a, b) => b.downloaded - a.downloaded);
      body.innerHTML = peers.length ? `<table><thead><tr><th>IP</th><th>Порт</th><th>Соединение</th><th>Клиент</th><th>Состояние</th><th class="r">Скачано</th><th class="r">Отдано</th></tr></thead><tbody>
        ${peers.map((p) => `<tr><td class="mono">${esc(p.ip)}</td><td>${p.port}</td><td>${esc(p.connection)}</td><td>${esc(p.client)}</td><td>${esc(p.state)}</td><td class="num r">${fmtSize(p.downloaded)}</td><td class="num r">${fmtSize(p.uploaded)}</td></tr>`).join('')}</tbody></table>
        <p class="muted">librqbit не отдаёт прогресс/скорость/флаги пира — только адрес, клиент и объёмы.</p>` : '<div class="empty">Нет подключённых пиров</div>';
    } else if (this.tab === 'files') {
      const files = this.extra?.files || [];
      const wanted = files.filter((f) => f.priority).map((f) => f.index);
      this.wanted = new Set(wanted);
      body.innerHTML = `<label><input type="checkbox" id="all" ${wanted.length === files.length ? 'checked' : ''}> все файлы</label>
        <span class="muted">приоритет: качать / пропустить (librqbit поддерживает только это)</span>
        <span class="muted" style="margin-left:12px">▶ — смотреть/слушать/читать прямо из торрента, не дожидаясь скачивания</span>
        <table><thead><tr><th></th><th>Имя</th><th class="r">Размер</th><th>Прогресс</th><th>Приоритет</th><th></th></tr></thead><tbody>
        ${files.map((f) => { const k = kind(f.name); return `<tr><td><input type="checkbox" data-idx="${f.index}" ${f.priority ? 'checked' : ''}></td><td class="mono">${esc(f.name)}</td><td class="num r">${fmtSize(f.size)}</td>
          <td><span class="bar ${f.progress >= 1 ? 'done' : ''}"><div style="width:${(f.progress * 100).toFixed(1)}%"></div></span>${(f.progress * 100).toFixed(1)}%</td><td>${f.priority ? 'качать' : 'пропущен'}</td>
          <td>${{ video: 1, audio: 1, pdf: 1, fb2: 1, djvu: 1 }[k] ? `<button class="link" data-play="${f.index}" data-kind="${k}" data-name="${esc(f.name)}" title="${{ video: 'Смотреть', audio: 'Слушать' }[k] || 'Читать'}">▶</button>` : ''}</td></tr>`; }).join('')}</tbody></table>`;
      const apply = () => api.setFiles(this.hash, { wanted: [...this.wanted] }).then(() => this.load()).catch((ex) => alert(ex.message));
      body.querySelector('#all').onchange = (e) => {
        this.wanted = e.target.checked ? new Set(files.map((f) => f.index)) : new Set();
        body.querySelectorAll('[data-idx]').forEach((c) => (c.checked = e.target.checked));
        apply();
      };
      body.querySelectorAll('[data-idx]').forEach((c) => (c.onchange = () => { c.checked ? this.wanted.add(+c.dataset.idx) : this.wanted.delete(+c.dataset.idx); apply(); }));
      body.querySelectorAll('[data-play]').forEach((b) => (b.onclick = () => playFile(this.hash, b.dataset.play, b.dataset.name, b.dataset.kind)));
    }
    // чужой торрент (админ смотрит) — только чтение: убрать управление (остаётся экспорт и ▶)
    if (t.mine === false) {
      body.querySelectorAll('.acts [data-act]:not([data-act=export]), .add, [data-del], [data-idx]').forEach((el) => el.remove());
      body.querySelector('#all')?.closest('label')?.remove();
    }
  }

  async act(a) {
    const h = this.hash, t = this.info;
    try {
      if (a === 'pause') await ((t.user_paused || t.status === 'paused' || t.status === 'queued') ? api.resume(h) : api.pause(h));
      if (a === 'category') {
        const v = await formDialog('Категория', [{ name: 'category', label: 'Категория', value: t.category || '', hint: 'пусто — без категории; новой — создадим' }]);
        if (v !== null) { await api.setCategory(h, v.category.trim()); document.dispatchEvent(new CustomEvent('torrents-changed')); }
      }
      if (a === 'tags') {
        const tags = await askList('Теги (через запятую)', t.tags);
        if (tags !== null) { await api.setTags(h, tags); document.dispatchEvent(new CustomEvent('torrents-changed')); }
      }
      if (a === 'limits') {
        const lim = await limitsDialog(t.limits);
        if (lim !== undefined) await api.setLimits(h, lim);
      }
      if (a === 'speed') {
        const v = await formDialog('Лимит скорости', [
          { name: 'dl', label: '↓ КБ/с (0 = без лимита)', type: 'number', value: Math.round((t.down_limit || 0) / 1024), min: 0 },
          { name: 'up', label: '↑ КБ/с (0 = без лимита)', type: 'number', value: Math.round((t.up_limit || 0) / 1024), min: 0 },
          { name: 'restart', label: 'Применить сейчас (перезапуск)', type: 'check', value: true },
        ]);
        if (v !== null) await api.setSpeed(h, (v.dl || 0) * 1024, (v.up || 0) * 1024, !!v.restart);
      }
      if (a === 'export') { const r = await api.exportTorrent(h); download(await r.blob(), `${t.name}.torrent`); }
      this.load();
    } catch (ex) { alert(ex.message); }
  }
}
customElements.define('torrent-details', TorrentDetails);
