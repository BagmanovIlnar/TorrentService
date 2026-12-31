import { api } from './api.js';
import { esc } from './util.js';
import { toast } from './ctxmenu.js';

// Обновление из браузера — как в hls-dl: последний релиз GitHub (CI собирает бинарник на каждый push в main).
// «Обновить» скачивает бинарник, сверяет sha256, подменяет файл и перезапускает сервис;
// страница ждёт перезапуска и показывает «✓ Обновление завершено». Только для админа.
const upd = document.getElementById('upd');
const $t = upd.querySelector('.t'), $go = upd.querySelector('[data-act=go]');
let rel = null, ver = {};
const REPO = 'https://github.com/BagmanovIlnar/TorrentService';

// новизна: сборка из CI знает свой коммит (sha) → сравниваем с тегом релиза; docker-сборка без sha → по времени
const available = (r) => (ver.sha ? !ver.sha.startsWith(r.tag) : Date.parse(r.published_at) / 1000 > (ver.built || 0));
const builtText = () => (ver.built ? new Date(ver.built * 1000).toLocaleString() : '?');
const relHtml = (r) => `Новая версия: <a href="${esc(r.page)}" target="_blank" rel="noopener">${esc(r.tag)}</a>${r.name ? ' — ' + esc(r.name) : ''}<small>${r.published_at ? new Date(r.published_at).toLocaleString() : ''} · установлена сборка от ${builtText()}</small>`;

export async function updateCheck() {
  const [vr, cr] = await Promise.all([
    fetch('/api/version').then((x) => x.json()).catch(() => ({})),
    api.updateCheck().catch((e) => ({ error: e.message })),
  ]);
  ver = vr;
  if (cr.error) return { error: cr.error };
  rel = cr.release?.tag ? cr.release : null;
  return { available: !!rel && available(rel), rel };
}

/** Страница «Обновление» в Настройках: box = html-поле формы */
export function mountUpdate(box) {
  box.innerHTML = `<div>Репозиторий GitHub</div><div><a href="${REPO}" target="_blank" rel="noopener">BagmanovIlnar/TorrentService</a></div>
    <div class="row"><button class="chk" type="button">Проверить обновления</button><button class="primary go" type="button" hidden>Обновить</button></div>
    <div class="st2"></div>`;
  const st = box.querySelector('.st2'), chk = box.querySelector('.chk'), go = box.querySelector('.go');
  const show = (res) => {
    st.classList.toggle('err', !!res.error);
    if (res.error) { st.textContent = 'Не удалось проверить: ' + res.error.slice(0, 400); return; }
    if (!res.rel) { st.textContent = 'В репозитории нет релизов'; return; }
    if (!res.available) {
      st.textContent = `Актуальная версия${ver.sha ? ` (${ver.sha.slice(0, 7)})` : ''} — сборка от ${builtText()}`;
      go.hidden = true;
      upd.hidden = true;
      return;
    }
    st.innerHTML = relHtml(res.rel);
    go.hidden = false;
    $go.hidden = false;
    $t.innerHTML = relHtml(res.rel);
    upd.hidden = false;
  };
  chk.onclick = () => { st.classList.remove('err'); st.textContent = 'Проверяю…'; updateCheck().then(show); };
  go.onclick = () => updateApply({ st, go });
  chk.onclick();
}

async function updateApply(page) {
  if (!rel) return;
  if (!confirm('Обновить сейчас? Сервис перезапустится, загрузки и раздача прервутся на минуту.')) return;
  const built = ver.built, tag = rel.tag;
  for (const b of [$go, page?.go].filter(Boolean)) b.disabled = true;
  upd.hidden = false;
  $t.textContent = 'Обновление… сервис перезапустится';
  const r = await fetch('/api/update/apply', { method: 'POST' }).catch(() => null);
  if (!r || !r.ok) {
    const why = r ? await r.text() : 'нет связи с сервером';
    upd.hidden = true;
    if (page) { page.st.classList.add('err'); page.st.textContent = 'Не получилось: ' + why.slice(0, 200); page.go.disabled = false; }
    return;
  }
  // ждём перезапуска: снова отвечает уже другая сборка → перезагрузить страницу (итог покажет .upd-уведомление)
  const t0 = Date.now();
  const poll = async () => {
    const v = await fetch('/api/version').then((x) => x.json()).catch(() => null);
    if (v && (v.built !== built || v.sha.startsWith(tag))) { sessionStorage.setItem('ts_upd_done', v.built); location.reload(); return; }
    if (Date.now() - t0 > 240000) { toast('Не дождался перезапуска — смотри docker logs service_torrent_service', true, 10000); upd.hidden = true; return; }
    const wait = `Жду перезапуска… ${Math.round((Date.now() - t0) / 1000)} с`; // видно, что процесс жив
    $t.textContent = wait;
    if (page) page.st.textContent = wait;
    setTimeout(poll, 3000);
  };
  setTimeout(poll, 3000);
}

upd.querySelector('[data-act=hide]').onclick = () => { upd.hidden = true; };
$go.onclick = () => updateApply();

// страница перезагрузилась после «Обновить» — сообщаем, чем закончилось (до проверки входа: после перезапуска
// сессии могли погаснуть, а итог виден и поверх окна входа)
const done = sessionStorage.getItem('ts_upd_done');
if (done) {
  sessionStorage.removeItem('ts_upd_done');
  $go.hidden = true;
  upd.querySelector('[data-act=hide]').hidden = false;
  $t.innerHTML = `✓ Обновление завершено<small>установлена сборка от ${new Date(+done * 1000).toLocaleString()}</small>`;
  upd.hidden = false;
  setTimeout(() => { if ($go.hidden) upd.hidden = true; }, 15000);
}
// проверка обновления — раз за заход, только админ (после установки — не нужна, только что поставили последний релиз)
document.addEventListener('auth-ok', () => {
  api.me().then((me) => me.role === 'admin' && !done && !sessionStorage.getItem('ts_upd')).then((ok) => {
    if (!ok) return;
    sessionStorage.setItem('ts_upd', '1');
    updateCheck().then((res) => {
      if (!res.available) return;
      $go.hidden = false;
      $t.innerHTML = relHtml(res.rel);
      upd.hidden = false;
    });
  }).catch(() => {});
});
