// Screens and remote-control navigation. All SMB work happens in the
// service (Rust/wasm); this file only renders lists and routes keys.
'use strict';

const KEY = {
  LEFT: 37, UP: 38, RIGHT: 39, DOWN: 40, ENTER: 13,
  BACK: 461, ESC: 27, BACKSPACE: 8,
  RED: 403, GREEN: 404, YELLOW: 405, BLUE: 406,
  PAGE_UP: 33, PAGE_DOWN: 34,
};

const VIDEO_EXT = ['mkv', 'mp4', 'm4v', 'mov', 'avi', 'ts', 'm2ts', 'mts', 'tp', 'trp', 'webm', 'wmv', 'asf', 'mpg', 'mpeg', 'vob', '3gp'];
const AUDIO_EXT = ['mp3', 'm4a', 'aac', 'flac', 'wav', 'ogg', 'opus'];

const $ = (id) => document.getElementById(id);

function h(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function ext(name) {
  const i = name.lastIndexOf('.');
  return i < 0 ? '' : name.slice(i + 1).toLowerCase();
}

function kind(entry) {
  if (entry.isDir) return 'dir';
  const e = ext(entry.name);
  if (VIDEO_EXT.includes(e)) return 'video';
  if (AUDIO_EXT.includes(e)) return 'audio';
  return 'other';
}

/** Picks the .srt next to a video: "Movie.srt" first, then "Movie.<lang>.srt". */
function findSubtitle(entries, name) {
  const base = name.slice(0, name.length - ext(name).length - 1).toLowerCase();
  const srts = entries.filter((e) => !e.isDir && ext(e.name) === 'srt');
  return srts.find((e) => e.name.toLowerCase() === base + '.srt') ||
    srts.find((e) => e.name.toLowerCase().startsWith(base + '.')) || null;
}

function fmtSize(n) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n < 10 && i ? n.toFixed(1) : Math.round(n)} ${units[i]}`;
}

function fmtDate(ms) {
  const d = new Date(ms);
  const p = (x) => String(x).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function isBack(code) {
  return code === KEY.BACK || code === KEY.ESC || code === KEY.BACKSPACE;
}

// ------------------------------------------------------------------ focus list

/** Vertical list of focusable rows with scrolling and pointer support. */
class FocusList {
  constructor(container, rows, onSelect) {
    this.rows = rows;
    this.onSelect = onSelect;
    this.index = 0;
    this.outer = h('div', 'list');
    this.inner = h('div', 'list-inner');
    this.outer.appendChild(this.inner);
    rows.forEach((row, i) => {
      row.el.addEventListener('mouseenter', () => this.focus(i));
      row.el.addEventListener('click', () => {
        this.focus(i);
        this.onSelect(row, i);
      });
      this.inner.appendChild(row.el);
    });
    container.appendChild(this.outer);
    this.focus(0);
  }

  focus(i) {
    if (!this.rows.length) return;
    i = Math.max(0, Math.min(i, this.rows.length - 1));
    const prev = this.rows[this.index];
    if (prev) prev.el.classList.remove('focused');
    this.index = i;
    const el = this.rows[i].el;
    el.classList.add('focused');
    const rowH = el.offsetHeight + 8;
    const visible = Math.max(1, Math.floor(this.outer.clientHeight / rowH));
    const top = Math.max(0, Math.min(i - Math.floor(visible / 2), this.rows.length - visible));
    this.inner.style.transform = `translateY(${-top * rowH}px)`;
  }

  current() {
    return this.rows[this.index];
  }

  handleKey(code) {
    switch (code) {
      case KEY.UP: this.focus(this.index - 1); return true;
      case KEY.DOWN: this.focus(this.index + 1); return true;
      case KEY.PAGE_UP: this.focus(this.index - 8); return true;
      case KEY.PAGE_DOWN: this.focus(this.index + 8); return true;
      case KEY.ENTER:
        if (this.current()) this.onSelect(this.current(), this.index);
        return true;
      default:
        return false;
    }
  }
}

function row(cls, icon, name, meta, data) {
  const el = h('div', `item ${cls || ''}`);
  el.appendChild(h('span', 'icon', icon));
  el.appendChild(h('span', 'name', name));
  if (meta) el.appendChild(h('span', 'meta', meta));
  return Object.assign({ el }, data);
}

// --------------------------------------------------------------------- screens

class ServersScreen {
  title() { return []; }

  legend() { return [['ok', 'Connect'], ['blue', 'Edit'], ['red', 'Delete']]; }

  render(main) {
    const servers = Store.load();
    const rows = servers.map((s) => row('', '🖧', s.name || s.host, s.user ? `${s.user}@${s.host}` : s.host, { server: s }));
    rows.push(row('action', '＋', 'Add server', '', { add: true }));
    this.list = new FocusList(main, rows, (r) => {
      if (r.add) App.push(new ServerFormScreen(null));
      else App.connect(r.server);
    });
    if (!servers.length) main.appendChild(h('div', 'message', 'Add your NAS to get started (host name or IP, plus SMB user and password).'));
  }

  onKey(code) {
    const r = this.list.current();
    if (r && r.server && code === KEY.BLUE) {
      App.push(new ServerFormScreen(r.server));
      return true;
    }
    if (r && r.server && code === KEY.RED) {
      Store.remove(r.server.id);
      App.refresh();
      App.toast(`Removed ${r.server.name || r.server.host}`);
      return true;
    }
    return this.list.handleKey(code);
  }
}

class ServerFormScreen {
  constructor(server, opts) {
    this.server = server || { remember: true };
    this.opts = opts || {};
  }

  title() { return [this.server.id ? 'Edit server' : 'Add server']; }

  legend() { return [['ok', 'Edit field / press button'], ['', '▲▼ Move']]; }

  render(main) {
    const s = this.server;
    const form = h('div', 'form');
    if (this.opts.reason) form.appendChild(h('div', 'message error', this.opts.reason));
    const fields = [
      ['host', 'Host / IP', 'text', 'e.g. 192.168.1.20 or nas.local'],
      ['user', 'User', 'text', 'leave empty for guest'],
      ['password', 'Password', 'password', ''],
      ['domain', 'Domain', 'text', 'optional (WORKGROUP)'],
      ['name', 'Display name', 'text', 'optional'],
    ];
    this.focusables = [];
    fields.forEach(([key, label, type, placeholder]) => {
      const f = h('div', 'field');
      f.appendChild(h('label', '', label));
      const input = document.createElement('input');
      input.type = type;
      input.placeholder = placeholder;
      input.value = s[key] || '';
      input.dataset.key = key;
      input.autocomplete = 'off';
      input.spellcheck = false;
      f.appendChild(input);
      form.appendChild(f);
      this.focusables.push({ el: input, input: true });
    });

    const remember = h('div', 'field');
    remember.appendChild(h('label', '', 'Remember password'));
    const toggle = h('div', 'button', s.remember === false ? 'No' : 'Yes');
    remember.appendChild(toggle);
    form.appendChild(remember);
    this.focusables.push({ el: toggle, action: () => (toggle.textContent = toggle.textContent === 'Yes' ? 'No' : 'Yes') });
    this.rememberToggle = toggle;

    const buttons = h('div', 'buttons');
    const save = h('div', 'button primary', 'Save & connect');
    const cancel = h('div', 'button', 'Cancel');
    buttons.appendChild(save);
    buttons.appendChild(cancel);
    form.appendChild(buttons);
    this.focusables.push({ el: save, action: () => this.submit(), row: 'buttons' });
    this.focusables.push({ el: cancel, action: () => App.pop(), row: 'buttons' });
    form.appendChild(h('div', 'hint', 'Uses SMB2/3 on port 445. On an ASUSTOR NAS, enable "CIFS/SMB" under Services → Windows File Service.'));

    main.appendChild(form);
    this.focusables.forEach((f, i) => {
      f.el.addEventListener('click', () => {
        this.focus(i);
        this.activate();
      });
    });
    this.index = 0;
    this.focus(this.opts.focusPassword ? 2 : 0);
  }

  focus(i) {
    i = Math.max(0, Math.min(i, this.focusables.length - 1));
    this.focusables[this.index].el.classList.remove('focused');
    this.index = i;
    this.focusables[i].el.classList.add('focused');
  }

  activate() {
    const f = this.focusables[this.index];
    if (f.input) f.el.focus(); // opens the TV's virtual keyboard
    else if (f.action) f.action();
  }

  submit() {
    const s = Object.assign({}, this.server);
    this.focusables.filter((f) => f.input).forEach((f) => (s[f.el.dataset.key] = f.el.value.trim()));
    if (!s.host) {
      App.toast('Host is required', true);
      this.focus(0);
      return;
    }
    s.remember = this.rememberToggle.textContent === 'Yes';
    const stored = Object.assign({}, s);
    if (!s.remember) delete stored.password;
    const saved = Store.upsert(stored);
    s.id = saved.id;
    App.pop();
    App.connect(s);
  }

  onKey(code, e) {
    const f = this.focusables[this.index];
    const editing = document.activeElement === f.el && f.input;
    if (editing) {
      if (code === KEY.ENTER || code === KEY.DOWN) {
        f.el.blur();
        this.focus(this.index + 1);
        return true;
      }
      if (code === KEY.UP) {
        f.el.blur();
        this.focus(this.index - 1);
        return true;
      }
      if (code === KEY.BACK) {
        f.el.blur();
        return true;
      }
      return false; // let the input handle typing, cursor keys, backspace
    }
    switch (code) {
      case KEY.UP: this.focus(this.index - (f.row === 'buttons' && this.index === this.focusables.length - 1 ? 2 : 1)); return true;
      case KEY.DOWN: this.focus(this.index + 1); return true;
      case KEY.LEFT: if (f.row === 'buttons') this.focus(this.index - 1); return true;
      case KEY.RIGHT: if (f.row === 'buttons') this.focus(this.index + 1); return true;
      case KEY.ENTER: this.activate(); return true;
      default: return false;
    }
  }
}

class SharesScreen {
  constructor(server) {
    this.server = server;
  }

  title() { return [this.server.name || this.server.host]; }

  legend() { return [['ok', 'Open'], ['red', 'Refresh']]; }

  render(main) {
    main.appendChild(h('div', 'message', 'Loading shares…'));
    App.smb(this.server, 'listShares', {})
      .then((res) => {
        if (App.top() !== this) return;
        main.textContent = '';
        const rows = res.shares
          .sort((a, b) => a.name.localeCompare(b.name))
          .map((s) => row('dir', '🗀', s.name, s.comment, { share: s.name }));
        rows.push(row('action', '⌨', 'Open share by name…', '', { manual: true }));
        this.list = new FocusList(main, rows, (r) => this.open(r));
      })
      .catch((err) => {
        if (App.top() !== this) return;
        main.textContent = '';
        main.appendChild(h('div', 'message error', `Could not list shares: ${err.message}`));
        this.list = new FocusList(main, [row('action', '⌨', 'Open share by name…', '', { manual: true })], (r) => this.open(r));
      });
  }

  open(r) {
    if (r.manual) {
      App.push(new ShareNameScreen(this.server));
      return;
    }
    App.push(new DirScreen(this.server, r.share, '/'));
  }

  onKey(code) {
    if (code === KEY.RED) {
      App.refresh();
      return true;
    }
    return this.list ? this.list.handleKey(code) : false;
  }
}

class ShareNameScreen {
  constructor(server) {
    this.server = server;
  }

  title() { return [this.server.name || this.server.host, 'Share name']; }

  legend() { return [['ok', 'Edit / open']]; }

  render(main) {
    const form = h('div', 'form');
    const f = h('div', 'field');
    f.appendChild(h('label', '', 'Share name'));
    this.input = document.createElement('input');
    this.input.placeholder = 'e.g. Media';
    f.appendChild(this.input);
    form.appendChild(f);
    main.appendChild(form);
    this.input.classList.add('focused');
  }

  onKey(code) {
    const editing = document.activeElement === this.input;
    if (editing && code === KEY.BACK) {
      this.input.blur();
      return true;
    }
    if (code !== KEY.ENTER) return false;
    if (!editing) {
      this.input.focus();
      return true;
    }
    this.input.blur();
    const share = this.input.value.trim().replace(/^[\\/]+|[\\/]+$/g, '');
    if (share) App.replace(new DirScreen(this.server, share, '/'));
    return true;
  }
}

class DirScreen {
  constructor(server, share, path) {
    this.server = server;
    this.share = share;
    this.path = path;
    this.focusName = null;
  }

  title() {
    return [this.server.name || this.server.host, this.share].concat(this.path.split('/').filter(Boolean));
  }

  legend() {
    return [['ok', 'Open / play'], ['green', 'Play in built-in player'], ['red', 'Refresh'], ['', 'Back: up']];
  }

  render(main) {
    main.appendChild(h('div', 'message', 'Loading…'));
    const started = Date.now();
    App.smb(this.server, 'listDir', { share: this.share, path: this.path })
      .then((res) => {
        if (App.top() !== this) return;
        main.textContent = '';
        const entries = (this.entries = res.entries).sort((a, b) =>
          a.isDir !== b.isDir ? (a.isDir ? -1 : 1) : a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }));
        const icons = { dir: '🗀', video: '▶', audio: '♪', other: '·' };
        const rows = entries.map((e) => {
          const k = kind(e);
          const meta = e.isDir ? fmtDate(e.mtime) : `${fmtSize(e.size)}   ${fmtDate(e.mtime)}`;
          return row(k, icons[k], e.name, meta, { entry: e, kind: k });
        });
        if (!rows.length) {
          main.appendChild(h('div', 'empty', 'This folder is empty.'));
          this.list = null;
        } else {
          this.list = new FocusList(main, rows, (r) => this.open(r, false));
          const i = this.focusName ? rows.findIndex((r) => r.entry.name === this.focusName) : -1;
          if (i >= 0) this.list.focus(i);
        }
        App.status(`${entries.length} items · ${Date.now() - started} ms`);
      })
      .catch((err) => {
        if (App.top() !== this) return;
        main.textContent = '';
        main.appendChild(h('div', 'message error', err.message));
      });
  }

  childPath(name) {
    return (this.path.endsWith('/') ? this.path : this.path + '/') + name;
  }

  // Plays in the TV's system player by default; inApp (Green) uses the
  // built-in <video> player, which is also the fallback.
  open(r, inApp) {
    const e = r.entry;
    this.focusName = e.name;
    if (e.isDir) {
      App.push(new DirScreen(this.server, this.share, this.childPath(e.name)));
      return;
    }
    if (r.kind !== 'video' && r.kind !== 'audio') {
      App.toast('This file type cannot be played');
      return;
    }
    App.smb(this.server, 'getStreamUrl', { share: this.share, path: this.childPath(e.name) })
      .then((res) => {
        if (inApp) {
          Player.play(res.url, e.name);
          return;
        }
        const sub = r.kind === 'video' && findSubtitle(this.entries || [], e.name);
        const subUrl = sub
          ? App.smb(this.server, 'getStreamUrl', { share: this.share, path: this.childPath(sub.name) })
            .then((s) => s.url, () => '')
          : Promise.resolve('');
        return subUrl
          .then((subtitle) => Player.playExternal(res.url, e.name, subtitle)
            .then((id) => App.toast(subtitle ? `Opened in ${id} with ${sub.name}` : `Opened in ${id}`)))
          .catch((err) => {
            App.toast(`System player unavailable (${err.message}); using built-in player`, true);
            Player.play(res.url, e.name);
          });
      })
      .catch((err) => App.toast(err.message, true));
  }

  onKey(code) {
    if (code === KEY.RED) {
      if (this.list && this.list.current()) this.focusName = this.list.current().entry.name;
      App.refresh();
      return true;
    }
    if (code === KEY.GREEN && this.list && this.list.current()) {
      this.open(this.list.current(), true);
      return true;
    }
    return this.list ? this.list.handleKey(code) : false;
  }
}

// ------------------------------------------------------------------------- app

const App = (() => {
  const stack = [];
  // server.id -> sessionId
  const sessions = new Map();
  let toastTimer = null;

  function top() {
    return stack[stack.length - 1];
  }

  function render() {
    const s = top();
    const main = $('screen');
    main.textContent = '';
    status('');
    $('crumbs').textContent = s.title().join('  ›  ');
    const legend = $('legend');
    legend.textContent = '';
    s.legend().forEach(([key, label]) => {
      const span = h('span');
      if (key) span.appendChild(h('span', `key ${key}`));
      span.appendChild(document.createTextNode(label));
      legend.appendChild(span);
    });
    s.render(main);
  }

  function push(s) {
    stack.push(s);
    render();
  }

  function pop() {
    if (stack.length > 1) {
      stack.pop();
      render();
      return true;
    }
    return false;
  }

  function replace(s) {
    stack.pop();
    push(s);
  }

  function status(text) {
    $('status').textContent = text;
  }

  function toast(text, error) {
    const t = $('toast');
    t.textContent = text;
    t.className = error ? 'error' : '';
    t.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (t.hidden = true), error ? 6000 : 3000);
  }

  async function openSession(server) {
    const res = await Luna.smb('connect', {
      host: server.host,
      user: server.user,
      password: server.password,
      domain: server.domain,
    });
    sessions.set(server.id, res.sessionId);
    return res;
  }

  /** Calls the service for a server, re-opening the session if the service restarted. */
  async function smb(server, method, params) {
    if (!sessions.has(server.id)) await openSession(server);
    const call = () => Luna.smb(method, Object.assign({ sessionId: sessions.get(server.id) }, params));
    try {
      return await call();
    } catch (err) {
      if (err.code !== 'NO_SESSION') throw err;
      await openSession(server);
      return call();
    }
  }

  function connect(server) {
    if (server.user && !server.password) {
      push(new ServerFormScreen(server, { focusPassword: true, reason: 'Enter the password to connect.' }));
      return;
    }
    status(`Connecting to ${server.host}…`);
    openSession(server)
      .then((res) => {
        status('');
        toast(`Connected · SMB ${res.dialect}${res.guest ? ' · guest' : ''}${res.signing ? ' · signed' : ''}`);
        push(new SharesScreen(server));
      })
      .catch((err) => {
        status('');
        toast(`Connection failed: ${err.message}`, true);
      });
  }

  document.addEventListener('keydown', (e) => {
    if (Player.handleKey(e)) return;
    const s = top();
    if (s.onKey(e.keyCode, e)) {
      e.preventDefault();
      return;
    }
    // Backspace/Escape inside a text field edit the field, not navigation.
    const typing = document.activeElement && document.activeElement.tagName === 'INPUT';
    if (isBack(e.keyCode) && !(typing && e.keyCode !== KEY.BACK)) {
      e.preventDefault();
      if (!pop() && e.keyCode === KEY.BACK) window.close(); // exit from the root screen
    }
  });

  // Stop playback when the app goes to the background.
  document.addEventListener('visibilitychange', () => {
    if (document.hidden && Player.isOpen()) Player.close();
  });

  return {
    push, pop, replace, top, toast, status, connect, smb,
    refresh: render,
    start: () => push(new ServersScreen()),
  };
})();

App.start();
