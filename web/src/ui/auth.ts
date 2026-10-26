// Sign-in, invite-key join and first-run setup pages: one small, quiet form each.

import { api, ApiError, checkPassword, checkUsername, errorMessage, type User } from '../api';
import { passwordInput } from './account';
import { h } from './dom';
import { logoSvg } from './icons';
import { busy, field, formError, showError } from './modal';

const finePointer = window.matchMedia('(pointer: fine)');

function shell(title: string, sub: string, form: HTMLElement, foot?: Node | null): HTMLElement {
  const logo = h('div', { class: 'auth__logo', 'aria-hidden': 'true' });
  logo.innerHTML = logoSvg;
  return h(
    'div',
    { class: 'auth' },
    h('main', { class: 'auth__card', id: 'main' }, logo, h('h1', { class: 'auth__title' }, title), h('p', { class: 'auth__sub' }, sub), form),
    foot ? h('footer', { class: 'auth__foot' }, foot) : null,
  );
}

/** An in-app link (keeps modifier-click working). */
function appLink(label: string, href: string, go: () => void): HTMLAnchorElement {
  const a = h('a', { class: 'auth__link', href }, label);
  a.addEventListener('click', (e) => {
    if (e.metaKey || e.ctrlKey || e.shiftKey) return;
    e.preventDefault();
    go();
  });
  return a;
}

function textInput(attrs: Record<string, string | boolean>): HTMLInputElement {
  return h('input', { class: 'input', type: 'text', autocapitalize: 'none', autocorrect: 'off', spellcheck: 'false', required: true, ...attrs });
}

export function signInPage(opts: {
  anonymousDocs: boolean;
  notice?: string | null;
  onSignedIn: (u: User) => void;
  onTempDoc: () => void;
  onJoin: () => void;
}): HTMLElement {
  const username = textInput({ name: 'username', autocomplete: 'username', inputmode: 'text', enterkeyhint: 'next' });
  const pw = passwordInput('current-password', { name: 'password', enterkeyhint: 'go' });
  const err = formError();
  const submit = h('button', { class: 'btn btn--primary btn--block', type: 'submit' }, 'Sign in');
  const notice = opts.notice ? h('p', { class: 'auth__notice', role: 'status' }, opts.notice) : null;
  const form = h(
    'form',
    { class: 'auth__form', method: 'post', action: '/api/auth/login', novalidate: true },
    notice,
    field('Username', username),
    field('Password', pw.input, pw.toggle),
    err,
    submit,
  );
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    const u = username.value.trim();
    if (!u) return showError(err, 'Enter your username.'), username.focus();
    if (!pw.input.value) return showError(err, 'Enter your password.'), pw.input.focus();
    showError(err, null);
    void busy(submit, async () => {
      try {
        opts.onSignedIn(await api.login(u, pw.input.value));
      } catch (ex) {
        showError(err, errorMessage(ex));
        pw.input.select();
      }
    });
  });
  const foot = h(
    'div',
    { class: 'auth__links' },
    h('span', null, appLink('Have an invite key?', '/join', opts.onJoin)),
    opts.anonymousDocs
      ? h('span', null, appLink('Start a temporary doc', '/d', opts.onTempDoc), h('span', { class: 'auth__muted' }, ' · anyone with the link can edit'))
      : null,
  );
  const page = shell('Weft', 'Your notes, on every device.', form, foot);
  if (finePointer.matches) queueMicrotask(() => username.focus({ preventScroll: true }));
  return page;
}

export function setupPage(opts: { onDone: (u: User) => void }): HTMLElement {
  const token = textInput({ name: 'token', autocomplete: 'off', class: 'input input--mono', enterkeyhint: 'next' });
  const username = textInput({ name: 'username', autocomplete: 'username', enterkeyhint: 'next', minlength: '3', maxlength: '32' });
  const pw = passwordInput('new-password', { name: 'password', minlength: '10', maxlength: '256', enterkeyhint: 'go' });
  const err = formError();
  const submit = h('button', { class: 'btn btn--primary btn--block', type: 'submit' }, 'Create admin account');
  const form = h(
    'form',
    { class: 'auth__form', method: 'post', action: '/api/auth/setup', novalidate: true },
    field('Bootstrap token', token, null, 'The WEFT_BOOTSTRAP_TOKEN value from the server’s environment file.'),
    field('Admin username', username, null, '3–32 letters, numbers, dot, dash or underscore.'),
    field('Password', pw.input, pw.toggle, 'At least 10 characters. A passphrase is great.'),
    err,
    submit,
  );
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    const t = token.value.trim();
    const u = username.value.trim();
    const problem = !t ? 'Paste the bootstrap token.' : checkUsername(u) ?? checkPassword(pw.input.value);
    if (problem) return showError(err, problem);
    showError(err, null);
    void busy(submit, async () => {
      try {
        opts.onDone(await api.setup(t, u, pw.input.value));
      } catch (ex) {
        showError(err, errorMessage(ex));
      }
    });
  });
  const page = shell('Welcome to Weft', 'Create the admin account for this server. You can add other people afterwards.', form);
  if (finePointer.matches) queueMicrotask(() => token.focus({ preventScroll: true }));
  return page;
}

/** The key from `#k=<key>`, remembered after it's dropped from the address bar (re-renders keep it). */
let urlKey = '';

/** Read `#k=<key>`, then drop the fragment from the address bar (and history) so the key doesn't linger. */
function takeInviteKey(): string {
  if (!location.hash) return urlKey;
  const m = /(?:^#|&)k=([^&]*)/.exec(location.hash);
  history.replaceState(history.state, '', location.pathname + location.search);
  if (m) {
    try {
      urlKey = decodeURIComponent(m[1]).trim();
    } catch {
      /* keep what we had */
    }
  }
  return urlKey;
}

export function joinPage(opts: { onJoined: (u: User) => void; onSignIn: () => void }): HTMLElement {
  const prefilled = takeInviteKey();
  const key = textInput({ name: 'invite-key', autocomplete: 'off', class: 'input input--mono', enterkeyhint: 'next', placeholder: 'weft_…', value: prefilled });
  const username = textInput({ name: 'username', autocomplete: 'username', enterkeyhint: 'next', minlength: '3', maxlength: '32' });
  const pw = passwordInput('new-password', { name: 'password', minlength: '10', maxlength: '256', enterkeyhint: 'go' });
  const err = formError();
  const submit = h('button', { class: 'btn btn--primary btn--block', type: 'submit' }, 'Create account');
  const form = h(
    'form',
    { class: 'auth__form', method: 'post', action: '/api/auth/join', novalidate: true },
    field('Invite key', key),
    field('Username', username, null, '3–32 letters, numbers, dot, dash or underscore.'),
    field('Password', pw.input, pw.toggle, 'At least 10 characters.'),
    err,
    submit,
  );
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    const k = key.value.trim();
    const u = username.value.trim();
    const problem = !k ? 'Paste your invite key.' : checkUsername(u) ?? checkPassword(pw.input.value);
    if (problem) return showError(err, problem);
    showError(err, null);
    void busy(submit, async () => {
      try {
        opts.onJoined(await api.join(k, u, pw.input.value));
      } catch (ex) {
        showError(err, errorMessage(ex));
        if (ex instanceof ApiError && ex.status === 403) key.select();
        else if (ex instanceof ApiError && ex.status === 409) username.select();
      }
    });
  });
  const foot = h('div', { class: 'auth__links' }, h('span', null, 'Already have an account? ', appLink('Sign in', '/', opts.onSignIn)));
  const page = shell(
    'Join Weft',
    prefilled ? 'You’ve been invited. Pick a username and password.' : 'Paste the invite key you were given, then pick a username and password.',
    form,
    foot,
  );
  if (finePointer.matches) queueMicrotask(() => (prefilled ? username : key).focus({ preventScroll: true }));
  return page;
}
