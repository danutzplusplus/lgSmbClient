// Saved servers in localStorage. Passwords are stored only when the user
// chooses "remember"; nothing is hard-coded (LG self-checklist).
'use strict';

const Store = (() => {
  const KEY = 'smbexplorer.servers';

  function load() {
    try {
      return JSON.parse(localStorage.getItem(KEY)) || [];
    } catch (e) {
      return [];
    }
  }

  function save(list) {
    try {
      localStorage.setItem(KEY, JSON.stringify(list));
    } catch (e) {
      /* storage unavailable: keep working in memory */
    }
  }

  function upsert(server) {
    const list = load();
    if (!server.id) server.id = String(Date.now());
    const i = list.findIndex((s) => s.id === server.id);
    if (i >= 0) list[i] = server;
    else list.push(server);
    save(list);
    return server;
  }

  function remove(id) {
    save(load().filter((s) => s.id !== id));
  }

  return { load, upsert, remove };
})();
