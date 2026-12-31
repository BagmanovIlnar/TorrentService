import { api } from './api.js';
import { formDialog, toast } from './ctxmenu.js';
import { esc } from './util.js';

// Импорт из qBittorrent: что скачано/раздаётся, категории (= подпапки), метки → теги, трекеры,
// приоритеты файлов и пауза. Данные: есть в загрузках — остаются на месте, нет — копируются из папки
// qBittorrent тем же путём (если она подключена: env QBT_COPY_FROM).
export async function qbtImportDialog() {
  const v = await formDialog('Импорт из qBittorrent', [
    { type: 'heading', label: 'Торренты переносятся как .torrent (экспорт из qBittorrent). Данные попадают в ваш каталог <downloads>/<логин>/downloads/<категория>/<имя>/: уже в загрузках — переносятся туда, нет — копируются из папки qBittorrent тем же путём (если она подключена: QBT_COPY_FROM)' },
    { name: 'url', label: 'WebUI', placeholder: 'http://192.168.1.37:8080', hint: 'адрес веб-интерфейса qBittorrent' },
    { name: 'user', label: 'Логин' },
    { name: 'pass', label: 'Пароль', type: 'password' },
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

// Ход импорта: опрос раз в секунду, «3/150 · имя» в toast, в конце — итог (или ошибка) и обновление списка.
// ponytail: toast общий — пока идёт импорт, перебивает другие сообщения.
async function watch() {
  let p;
  do {
    p = await api.qbtImportStatus().catch(() => null);
    if (!p) return;
    if (!p.running) break;
    toast(`Импорт из qBittorrent… ${p.done}/${p.total}${p.current ? ` · ${p.current.slice(0, 60)}` : ''}`, false, 4000);
    await new Promise((r) => setTimeout(r, 1000));
  } while (true);
  document.dispatchEvent(new CustomEvent('torrents-changed'));
  if (p.error) { toast('Импорт не удался: ' + p.error.slice(0, 400), true, 12000); return; }
  const r = p.result;
  const lines = [`Всего в qBittorrent: ${r.total}`, `Добавлено: ${r.added} (на паузе ${r.paused}; скопировано данных: ${r.copied})`, `Уже было: ${r.exists}`, `Пропущено: ${r.skipped.length}`];
  formDialog('Результат импорта', [
    { type: 'html', html: `<pre class="doc" style="font:14px/1.6 inherit;color:var(--text)">${lines.map(esc).join('\n')}</pre>` },
    ...(r.skipped.length ? [{ type: 'html', html: `<h3>Пропущенные</h3><pre class="doc" style="max-height:40vh;overflow:auto">${r.skipped.map((s) => esc(`${s.name} — ${s.reason}`)).join('\n')}</pre>` }] : []),
  ], { readonly: true });
}

// зашли (или F5) во время импорта — снова показываем ход
document.addEventListener('auth-ok', () => { api.qbtImportStatus().then((p) => p?.running && watch()).catch(() => {}); });
