import { api } from './api.js';
import { css, download, esc } from './util.js';

const PIECES = [['', 'авто'], ['262144', '256 КБ'], ['524288', '512 КБ'], ['1048576', '1 МБ'], ['2097152', '2 МБ'], ['4194304', '4 МБ'], ['8388608', '8 МБ'], ['16777216', '16 МБ']];

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: block; padding: 12px; overflow: auto; }
  form { display: grid; grid-template-columns: max-content 1fr; gap: 10px 16px; align-items: center; max-width: 720px; background: var(--panel); border: 1px solid var(--border); border-radius: var(--radius); padding: 14px 16px; }
  label { color: var(--muted); }
  .stack { display: flex; gap: 6px; align-items: center; }
  select#browse { max-width: 220px; }
  textarea { width: 100%; }
  .foot { grid-column: 1 / -1; display: flex; gap: 8px; align-items: center; }
  .note { grid-column: 1 / -1; color: var(--muted); font-size: 12px; }
  @media (max-width: 820px) {
    form { grid-template-columns: 1fr; gap: 6px; padding: 12px; }
    .note, .foot { grid-column: 1; }
    select#browse { max-width: none; flex: 1; min-width: 0; }
  }
</style>
<form>
  <h2 style="grid-column:1/-1">Создать .torrent (раздать папку из downloads/)</h2>
  <label>Путь</label>
  <div class="stack"><input id="path" type="text" placeholder="например: movies/film" style="width:260px">
    <select id="browse"><option value="">— подпапки —</option></select></div>
  <label>Имя</label><input id="name" type="text" placeholder="пусто = имя папки/файла">
  <label>Кусок</label><select id="piece">${PIECES.map(([v, l]) => `<option value="${v}">${l}</option>`).join('')}</select>
  <label>Трекеры</label><textarea id="trackers" rows="3" placeholder="по одному на строку"></textarea>
  <label><input type="checkbox" id="add"> добавить в сервис</label><input id="cat" type="text" placeholder="категория (по умолчанию = путь)">
  <div class="foot"><button type="submit" class="primary">Создать и скачать</button><span class="err"></span></div>
  <div class="note">Только админ. Полученный .torrent можно добавить сюда же: файлы уже на месте, сервис их проверит и начнёт раздавать.</div>
</form>`;

class TorrentCreate extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.appendChild(tpl.content.cloneNode(true));
    const $ = (s) => root.querySelector(s);
    this.$ = $;
    $('#path').onchange = () => this.browse();
    $('#browse').onchange = () => {
      if (!$('#browse').value) return;
      const base = $('#path').value.trim().replace(/\/$/, '');
      $('#path').value = base ? `${base}/${$('#browse').value}` : $('#browse').value;
      this.browse();
    };
    $('form').onsubmit = (e) => { e.preventDefault(); this.create(); };
    document.addEventListener('nav', (e) => { if (e.detail.view === 'create') this.browse(); });
  }

  async browse() {
    const path = this.$('#path').value.trim();
    try {
      const entries = await api.files(path);
      const sel = this.$('#browse');
      sel.innerHTML = '<option value="">— подпапки —</option>';
      for (const e of entries.filter((x) => x.is_dir)) sel.insertAdjacentHTML('beforeend', `<option value="${esc(e.name)}">${esc(e.name)}</option>`);
    } catch { /* нет такой папки */ }
  }

  async create() {
    const $ = this.$;
    $('.err').textContent = '';
    const path = $('#path').value.trim();
    if (!path) { $('.err').textContent = 'укажите путь'; return; }
    const name = path.split('/').pop();
    try {
      const r = await api.createTorrent({
        path,
        name: $('#name').value.trim() || null,
        trackers: $('#trackers').value.split('\n').map((s) => s.trim()).filter(Boolean),
        piece_length: $('#piece').value ? Number($('#piece').value) : null,
      });
      const blob = await r.blob();
      download(blob, `${name}.torrent`);
      if ($('#add').checked) {
        // данные остаются на месте: категория = папка внутри своего downloads/ (<путь без последнего сегмента>)
        if (!path.startsWith('downloads/')) { $('.err').textContent = 'путь должен начинаться с downloads/ — внутри вашего каталога'; return; }
        const cat = $('#cat').value.trim() || path.slice('downloads/'.length).split('/').slice(0, -1).join('/');
        await api.addTorrentFile(new File([blob], `${name}.torrent`), cat);
        document.dispatchEvent(new CustomEvent('torrents-changed'));
      }
    } catch (ex) { $('.err').textContent = ex.message; }
  }
}
customElements.define('torrent-create', TorrentCreate);
