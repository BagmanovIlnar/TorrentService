import { api } from './api.js';
import { css } from './util.js';
import { toast } from './ctxmenu.js';

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: block; padding: 10px 12px 0; flex-shrink: 0; }
  .box {
    background: var(--panel); border: 1px solid var(--border); border-radius: var(--radius);
    padding: 10px; display: flex; gap: 8px; flex-wrap: wrap; align-items: center;
  }
  input#magnet { flex: 1; min-width: 220px; width: auto; }
  input#cat, input#tags { width: 150px; }
  label.file { color: var(--muted); border: 1px dashed var(--border); border-radius: var(--radius); height: var(--ctl); display: inline-flex; align-items: center; padding: 0 12px; cursor: pointer; font-size: 12px; }
  @media (max-width: 820px) {
    :host { padding: 8px 8px 0; }
    .box { padding: 8px; gap: 6px; }
    input#magnet { flex-basis: 100%; min-width: 0; }
    input#cat, input#tags { flex: 1; width: auto; min-width: 120px; }
  }
  label.file:hover { color: var(--text); }
  label.check { color: var(--muted); font-size: 12px; display: flex; align-items: center; gap: 4px; }
  input[type=file] { display: none; }
  .err { width: 100%; min-height: 15px; margin-top: 2px; }
</style>
<div class="box">
  <input id="magnet" type="text" placeholder="magnet:?xt=urn:btih:… или infohash">
  <input id="cat" type="text" list="cat-list" placeholder="категория" title="Нет такой — создадим">
  <datalist id="cat-list"></datalist>
  <input id="tags" type="text" list="tag-list" placeholder="теги (через ,)">
  <datalist id="tag-list"></datalist>
  <label class="check"><input type="checkbox" id="paused"> на паузе</label>
  <label class="file">.torrent<input type="file" id="file" accept=".torrent" multiple></label>
  <button id="go" class="primary">Добавить</button>
  <div class="err"></div>
</div>`;

class TorrentAdd extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
    const $ = (s) => this.shadowRoot.querySelector(s);
    $('#go').onclick = () => this.addMagnet();
    // ponytail: false из on* = preventDefault, поэтому только if без возврата
    $('#magnet').onkeydown = (e) => { if (e.key === 'Enter') this.addMagnet(); };
    $('#file').onchange = (e) => this.addFiles(e.target.files);
    document.addEventListener('categories-changed', (e) => { $('#cat-list').innerHTML = e.detail.map((c) => `<option value="${c}">`).join(''); });
    document.addEventListener('tags-changed', (e) => { $('#tag-list').innerHTML = e.detail.map((c) => `<option value="${c}">`).join(''); });
    document.addEventListener('add-file', () => $('#file').click());
    document.addEventListener('focus-link', () => { $('#magnet').focus(); this.scrollIntoView(); });
  }

  get category() { return this.shadowRoot.getElementById('cat').value.trim(); }
  get tags() { return this.shadowRoot.getElementById('tags').value.split(',').map((s) => s.trim()).filter(Boolean); }
  get paused() { return this.shadowRoot.getElementById('paused').checked; }

  error(msg) { this.shadowRoot.querySelector('.err').textContent = msg; }

  // дедуп: торрент уже был у другого пользователя — сервер лишь подписал нас на общий экземпляр файлов
  static async sharedNote(info) {
    if (!(info?.subscribers?.length > 1)) return;
    const me = await api.me().catch(() => ({}));
    const others = info.subscribers.filter((s) => s !== me.name);
    // что там у владельца: скачан или ещё качается (мы присоединяемся к той же закачке)
    if (others.length) toast(`«${info.name}» уже есть у ${others.join(', ')} — ${info.progress >= 1 ? 'скачан' : `качается, ${Math.round(info.progress * 100)}%`}${info.category ? `, категория ${info.category}` : ''}. Расшарен вам, файлы не дублируются`, false, 7000);
  }

  done() {
    this.shadowRoot.getElementById('magnet').value = '';
    document.dispatchEvent(new CustomEvent('torrents-changed'));
  }

  async addMagnet() {
    const magnet = this.shadowRoot.getElementById('magnet').value.trim();
    if (!magnet) return;
    this.error('');
    try {
      await this.constructor.sharedNote(await api.addTorrent(magnet, this.category, this.tags, this.paused));
      this.done();
    } catch (ex) { this.error(ex.message); }
  }

  async addFiles(files) {
    if (!files.length) return;
    this.error('');
    for (const file of files) {
      try {
        await this.constructor.sharedNote(await api.addTorrentFile(file, this.category, this.tags, this.paused));
      } catch (ex) { this.error(`${file.name}: ${ex.message}`); }
    }
    this.shadowRoot.getElementById('file').value = '';
    this.done();
  }
}
customElements.define('torrent-add', TorrentAdd);
