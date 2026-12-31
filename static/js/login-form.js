import { api } from './api.js';
import { css } from './util.js';

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  /* окно входа — как в hls-dl: карточка на градиенте */
  :host { display: flex; align-items: center; justify-content: center; min-height: 100dvh; background: radial-gradient(1100px 500px at 75% -10%, #2a2350, #0c0c0e 70%); }
  form {
    background: #1c1c1e; border: 1px solid #2e2e33; border-radius: 14px; padding: 28px;
    width: min(320px, 92vw); display: grid; gap: 12px; box-shadow: 0 24px 70px #000c;
  }
  .lb { font-size: 20px; font-weight: 700; color: var(--accent); letter-spacing: .5px; }
  .lb small { display: block; font-size: 12px; font-weight: 400; color: #777; letter-spacing: 0; }
  input { height: 40px; padding: 0 10px; }
  button { height: auto; padding: 10px; }
  @media (max-width: 820px) { :host { padding: 16px; } form { max-width: 100%; box-sizing: border-box; } }
  input:focus { border-color: var(--accent); }
  /* автозаполнение браузера не должно белить поле */
  input:-webkit-autofill { -webkit-box-shadow: 0 0 0 1000px #1e1e1e inset; -webkit-text-fill-color: #eee; }
  button.primary { border: 0; }
  button.primary:hover { background: var(--accent-h); }
  .err { color: #f85149; font-size: 13px; min-height: 18px; margin: 0; }
</style>
<form>
  <div class="lb">⬇ TorrentService<small>мультипользовательский торрент-клиент</small></div>
  <input name="user" type="text" placeholder="Пользователь" autocomplete="username" required>
  <input name="pass" type="password" placeholder="Пароль" autocomplete="current-password" required>
  <div class="err"></div>
  <button class="primary">Войти</button>
</form>`;

class LoginForm extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
    this.shadowRoot.querySelector('form').onsubmit = async (e) => {
      e.preventDefault();
      const f = e.target;
      const err = this.shadowRoot.querySelector('.err');
      const btn = f.querySelector('button');
      btn.disabled = true;
      err.textContent = '';
      try {
        await api.login(f.user.value.trim(), f.pass.value);
        document.dispatchEvent(new CustomEvent('auth-ok'));
      } catch (ex) {
        err.textContent = ex.message === 'unauthorized' ? 'Неверный логин или пароль' : ex.message;
      } finally {
        btn.disabled = false;
      }
    };
  }
}
customElements.define('login-form', LoginForm);
