import { api } from './api.js';
import { css } from './util.js';
import { qbtImportDialog } from './qbt-import.js';

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: flex; align-items: center; gap: 6px; background: var(--panel); border-bottom: 1px solid var(--border); padding: 8px 12px; flex-wrap: wrap; }
  .title { font-weight: 600; color: var(--accent); margin-right: 6px; letter-spacing: .3px; }
  .sep { width: 1px; height: 20px; background: var(--border); margin: 0 4px; }
  .tabs { display: flex; gap: 2px; margin-left: auto; }
  .tabs button { background: none; border: 0; color: var(--muted); padding: 6px 10px; border-radius: var(--radius); }
  .tabs button { color: #ccc; }
  .tabs button.active { background: var(--accent); color: #fff; }
  .tabs button:hover { background: var(--panel2); color: #fff; }
  button.busy { color: var(--accent); border-color: var(--accent); animation: pulse 1.2s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: .45; } }
  .user { color: var(--muted); margin-left: 8px; }
  .user b { color: var(--text); font-weight: 500; }
  .menu { display: none; }
  @media (max-width: 820px) {
    :host { padding: 6px 8px; gap: 4px; }
    :host button { height: 32px; padding: 0 8px; }
    .sep { display: none; }
    .menu { display: inline-block; }
    .tabs { margin-left: 0; width: 100%; overflow-x: auto; order: 10; scrollbar-width: none; }
    .tabs button { padding: 0 10px; height: 32px; }
    .user { display: none; }
  }
</style>
<span class="title">⬇ TorrentService</span>
<button class="menu" data-act="menu" title="Фильтры и категории">☰</button>
<button class="primary" data-act="add" title="Добавить .torrent файл">＋ Файл</button>
<button data-act="link" title="Добавить magnet-ссылку">🔗 Ссылка</button>
<span class="sep"></span>
<button data-act="resume" title="Старт (выбранные)">▶</button>
<button data-act="pause" title="Стоп (выбранные)">⏸</button>
<button data-act="delete" class="danger" title="Удалить (выбранные)">✕</button>
<span class="sep"></span>
<button data-act="import" title="Импорт торрентов из qBittorrent">⇩ qBittorrent</button>
<button data-act="settings" title="Настройки">⚙</button>
<nav class="tabs">
  <button data-view="torrents" class="active">Торренты</button>
  <button data-view="log">Журнал</button>
  <button data-view="stats">Статистика</button>
  <button data-view="create">Создать</button>
  <button data-view="files">Файлы</button>
  <button data-view="users" hidden>Пользователи</button>
</nav>
<span class="user"></span>
<button data-act="logout">Выйти</button>`;

class AppHeader extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
    // «Пользователи» и ⚙ — только админам (импорт из qBittorrent — всем, торренты попадают импортирующему);
    // в AUTH_MODE=ad пользователей заводят и удаляют только в AD — вкладки нет (API отвечает 409)
    // проверяем при загрузке и после каждого логина
    const checkAdmin = () => api.me().then((me) => {
      this.me = me;
      this.shadowRoot.querySelector('[data-view=users]').hidden = me.role !== 'admin' || me.auth_mode === 'ad';
      this.shadowRoot.querySelector('.user').innerHTML = `<b>${me.name}</b> · ${me.role === 'admin' ? 'админ' : 'пользователь'}`;
    }).catch(() => {});
    checkAdmin();
    document.addEventListener('auth-ok', checkAdmin);
    // идёт импорт из qBittorrent — кнопка ⇩ светится и считает; клик открывает ход, а не форму
    document.addEventListener('import-progress', (e) => {
      const b = this.shadowRoot.querySelector('[data-act=import]');
      const p = e.detail;
      b.classList.toggle('busy', !!p);
      b.textContent = p ? `⇩ ${p.done}/${p.total}` : '⇩ qBittorrent';
      b.title = p ? 'Идёт импорт из qBittorrent — нажмите, чтобы посмотреть ход' : 'Импорт торрентов из qBittorrent';
    });
    this.shadowRoot.addEventListener('click', (e) => {
      const b = e.target.closest('button');
      if (!b) return;
      if (b.dataset.view) {
        this.shadowRoot.querySelectorAll('.tabs button').forEach((x) => x.classList.remove('active'));
        b.classList.add('active');
        document.dispatchEvent(new CustomEvent('nav', { detail: { view: b.dataset.view } }));
        return;
      }
      switch (b.dataset.act) {
        case 'add': document.dispatchEvent(new CustomEvent('add-file')); break;
        case 'link': document.dispatchEvent(new CustomEvent('focus-link')); break;
        case 'resume': case 'pause': case 'delete':
          document.dispatchEvent(new CustomEvent('selection-action', { detail: { action: b.dataset.act } }));
          break;
        case 'settings': document.dispatchEvent(new CustomEvent('open-settings')); break;
        case 'import': qbtImportDialog(); break;
        case 'menu': document.querySelector('filter-sidebar').classList.toggle('open'); break;
        case 'logout': api.logout().catch(() => {}).then(() => document.dispatchEvent(new CustomEvent('logout'))); break;
      }
    });
  }
}
customElements.define('app-header', AppHeader);
