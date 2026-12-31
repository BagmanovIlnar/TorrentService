import { api } from './api.js';
import { formDialog } from './ctxmenu.js';
import { mountUpdate } from './update.js';

// Настройки (админ). Не-админ видит то же окно только для чтения.
class SettingsDialog extends HTMLElement {
  async open() {
    const [s, me] = await Promise.all([api.settings(), api.me().catch(() => ({ role: 'user' }))]);
    const admin = me.role === 'admin';
    const kb = (v) => Math.round((v || 0) / 1024);
    const v = await formDialog('Настройки', [
      { label: 'Скорость', fields: [
        { type: 'heading', label: 'КБ/с, 0 = без лимита' },
        { name: 'dl', label: '↓ загрузка', type: 'number', value: kb(s.dl_limit_bps), min: 0 },
        { name: 'up', label: '↑ отдача', type: 'number', value: kb(s.up_limit_bps), min: 0 },
        { name: 'alt_dl', label: '«Черепаха» ↓', type: 'number', value: kb(s.alt_dl_limit_bps), min: 0 },
        { name: 'alt_up', label: '«Черепаха» ↑', type: 'number', value: kb(s.alt_up_limit_bps), min: 0 },
        { type: 'heading', label: '«Черепаха» переключается кнопкой 🐢 в статус-баре' },
      ] },
      { label: 'Раздача', fields: [
        { type: 'heading', label: 'По умолчанию для всех торрентов; для категории и отдельного торрента — переопределяется' },
        { name: 'ratio', label: 'Ратио', type: 'number', value: s.share_limits.ratio, step: '0.05', min: 0 },
        { name: 'minutes', label: 'Сидировать не дольше, мин', type: 'number', value: s.share_limits.minutes, min: 0 },
        { name: 'inactive', label: 'Без исходящего трафика, мин', type: 'number', value: s.share_limits.inactive_minutes, min: 0 },
        { name: 'action', label: 'При срабатывании', type: 'select', value: s.share_limits.action, options: [['stop', 'Пауза'], ['remove', 'Удалить с файлами']] },
      ] },
      { label: 'Очередь', fields: [
        { type: 'heading', label: '0 = без ограничения; сверх лимита — на паузе до освобождения слота' },
        { name: 'max_dl', label: 'Макс. активных загрузок', type: 'number', value: s.max_active_downloads, min: 0 },
        { name: 'max_ul', label: 'Макс. активных раздач', type: 'number', value: s.max_active_uploads, min: 0 },
      ] },
      { label: 'Добавление', fields: [
        { type: 'heading', label: 'Новые торренты' },
        { name: 'start_paused', label: 'Добавлять на паузе', type: 'check', value: s.start_paused },
        { name: 'add_trackers', label: 'Доп. трекеры', type: 'textarea', value: s.add_trackers.join('\n'), hint: 'по одному на строку, добавляются к каждому новому торренту' },
      ] },
      // «Обновление» — только администраторам: остальным API отвечает 403
      ...(admin ? [{ label: 'Обновление', fields: [{ type: 'html', name: 'updset', html: '' }] }] : []),
    ], { readonly: !admin, submit: 'Сохранить', mount: (d) => admin && mountUpdate(d.querySelector('.updset')) });
    if (v === null || !admin) return;
    const settings = {
      dl_limit_bps: (v.dl || 0) * 1024,
      up_limit_bps: (v.up || 0) * 1024,
      alt_dl_limit_bps: (v.alt_dl || 0) * 1024,
      alt_up_limit_bps: (v.alt_up || 0) * 1024,
      alt_enabled: s.alt_enabled,
      share_limits: { ratio: v.ratio || 0, minutes: v.minutes || 0, inactive_minutes: v.inactive || 0, action: v.action },
      max_active_downloads: v.max_dl || 0,
      max_active_uploads: v.max_ul || 0,
      add_trackers: v.add_trackers.split('\n').map((x) => x.trim()).filter(Boolean),
      start_paused: !!v.start_paused,
    };
    try {
      await api.saveSettings(settings);
      document.dispatchEvent(new CustomEvent('torrents-changed'));
    } catch (ex) { alert(ex.message); }
  }
}
customElements.define('settings-dialog', SettingsDialog);
