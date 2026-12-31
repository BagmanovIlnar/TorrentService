import { api } from './api.js';
import { formDialog, toast } from './ctxmenu.js';

// Импорт из qBittorrent: что скачано/раздаётся, категории (= подпапки), метки → теги, трекеры,
// приоритеты файлов и пауза. Данные: есть в загрузках — остаются на месте, нет — копируются из папки
// qBittorrent тем же путём (если она подключена: env QBT_COPY_FROM).
// Ход импорта — панель справа под шапкой (прогресс-бар, N/M · имя, живые счётчики) и счётчик на кнопке ⇩
// в шапке; панель можно скрыть, импорт продолжается. По окончании панель показывает итог.
export async function qbtImportDialog() {
  // импорт уже идёт — показываем ход, а не форму
  const st = await api.qbtImportStatus().catch(() => null);
  if (st?.running) return watch();
  const v = await formDialog('Импорт из qBittorrent', [
    { type: 'heading', label: 'Торренты переносятся как .torrent (экспорт из qBittorrent). Данные попадают в ваш каталог <downloads>/<логин>/downloads/<категория>/<имя>/: уже в загрузках — переносятся туда, нет — копируются из папки qBittorrent тем же путём (если она подключена: QBT_COPY_FROM)' },
    { name: 'url', label: 'WebUI', placeholder: 'http://192.168.1.37:8080', hint: 'адрес веб-интерфейса qBittorrent' },
    { name: 'user', label: 'Логин' },
    { name: 'pass', label: 'Пароль', type: 'password' },
    { name: 'only', label: 'Только эти торренты', placeholder: 'Фильм 2024  или  ab12cd…', hint: 'часть имени или хэш, через запятую; пусто — все торренты qBittorrent' },
    { type: 'heading', label: 'Пути' },
    { name: 'map_from', label: 'Путь в qBittorrent', placeholder: '/data/torrents', hint: 'начало пути к данным у qBittorrent' },
    { name: 'map_to', label: 'Здесь', placeholder: '/downloads/<логин>/downloads', hint: 'чем заменить; пусто — пути совпадают. Категория = подпапка внутри вашего downloads' },
    { type: 'heading', label: 'Что переносить' },
    { name: 'paused_as_paused', label: 'Остановленные в qBittorrent — добавить на паузе', type: 'check', value: true },
    { name: 'trackers', label: 'Трекеры', type: 'check', value: true },
    { name: 'tags', label: 'Метки → теги', type: 'check', value: true },
    { name: 'file_priority', label: 'Пропущенные файлы (приоритет 0) — не качать', type: 'check', value: true },
    { name: 'move_to_category', label: 'Категории qBittorrent → папки: данные переносятся в <категория>/<имя>/', type: 'check', value: true, hint: 'здесь категория = подпапка в загрузках; у qBittorrent она часто просто метка. Снять — файлы останутся на месте, категория станет равна их папке' },
    { name: 'skip_missing', label: 'Пропускать, если файлов нет на диске', type: 'check', value: true },
  ], { submit: 'Импортировать' });
  if (v === null) return;
  try {
    await api.qbtImport(v); // запускает и отвечает сразу — ход смотрим опросом
  } catch (ex) {
    toast('Импорт не удался: ' + ex.message.slice(0, 400), true, 12000);
    return;
  }
  await watch();
}

let panel = null; // панель хода (одна на страницу), живёт до «Закрыть» после итога
let watching = false;

// existing panel returned as is (even hidden by «Скрыть»); un-hide only on explicit request
function showPanel() {
  if (panel) return panel;
  panel = document.createElement('div');
  panel.className = 'upd imp';
  panel.innerHTML = '<div class="t"><b>Импорт из qBittorrent</b><div class="bar"><div></div></div><div class="line"></div><pre class="doc" hidden></pre></div><button class="x">Скрыть</button>';
  panel.querySelector('.x').onclick = () => { panel.hidden = true; }; // импорт идёт дальше — ход на кнопке ⇩
  document.getElementById('app-view').insertBefore(panel, document.getElementById('main')); // в потоке под шапкой, ничего не перекрывает
  return panel;
}

// ход импорта: опрос раз в секунду; в конце панель превращается в итог (или ошибку), список обновляется
async function watch() {
  if (watching) { showPanel(); panel.hidden = false; return; } // клик по ⇩ во время импорта — снова показать
  watching = true;
  try {
    let p;
    do {
      p = await api.qbtImportStatus().catch(() => null);
      if (!p) return;
      if (!p.running) break;
      const el = showPanel();
      el.querySelector('.bar > div').style.width = p.total ? `${(p.done / p.total) * 100}%` : '0%';
      el.querySelector('.line').textContent = `${p.done}/${p.total}${p.current ? ` · ${p.current.slice(0, 80)}` : ''}${p.added || p.skipped ? ` — добавлено ${p.added}, пропущено ${p.skipped}` : ''}`;
      document.dispatchEvent(new CustomEvent('import-progress', { detail: p }));
      await new Promise((r) => setTimeout(r, 1000));
    } while (true);
    document.dispatchEvent(new CustomEvent('import-progress', { detail: null }));
    document.dispatchEvent(new CustomEvent('torrents-changed'));
    const el = showPanel();
    const line = el.querySelector('.line'), pre = el.querySelector('pre');
    el.hidden = false; // итог показываем всегда, даже если ход скрыли
    el.querySelector('.bar').hidden = true;
    const x = el.querySelector('.x');
    x.textContent = 'Закрыть';
    x.onclick = () => { panel.remove(); panel = null; };
    if (p.error) { line.textContent = 'Импорт не удался: ' + p.error.slice(0, 400); line.classList.add('err'); return; }
    const r = p.result || { total: 0, added: 0, paused: 0, copied: 0, exists: 0, skipped: [] };
    line.textContent = `Готово. В qBittorrent: ${r.total} · добавлено ${r.added} (на паузе ${r.paused}, скопировано данных ${r.copied}) · уже было ${r.exists} · пропущено ${r.skipped.length}`;
    if (r.skipped.length) { pre.hidden = false; pre.textContent = r.skipped.map((s) => `${s.name} — ${s.reason}`).join('\n'); }
  } finally {
    watching = false;
  }
}

// зашли (или F5) во время импорта — снова показываем ход
document.addEventListener('auth-ok', () => { api.qbtImportStatus().then((p) => p?.running && watch()).catch(() => {}); });
