// Full-screen in-app player on the TV's hardware media pipeline, plus an
// experimental hand-off to LG's built-in media player app.
'use strict';

const Player = (() => {
  const el = (id) => document.getElementById(id);
  const root = el('player');
  const video = el('video');
  const osd = el('osd');
  const spinner = el('spinner');

  let open = false;
  let onClose = null;
  let osdTimer = null;
  let stopKeepAlive = null;

  // Candidate system players for the hand-off, tried in order. The payload
  // mirrors what the DLNA renderer path passes to the media app; this is not
  // a documented API, so failures fall back to the in-app player.
  const SYSTEM_PLAYERS = ['com.webos.app.mediadiscovery', 'com.webos.app.photovideo'];

  function fmt(t) {
    if (!isFinite(t)) return '--:--';
    t = Math.max(0, Math.floor(t));
    const h = Math.floor(t / 3600);
    const m = Math.floor((t % 3600) / 60);
    const s = String(t % 60).padStart(2, '0');
    return h ? `${h}:${String(m).padStart(2, '0')}:${s}` : `${m}:${s}`;
  }

  function showOsd(ms) {
    osd.classList.remove('hidden');
    clearTimeout(osdTimer);
    if (!video.paused) osdTimer = setTimeout(() => osd.classList.add('hidden'), ms || 3500);
  }

  function update() {
    const d = video.duration;
    el('osd-time').textContent = `${fmt(video.currentTime)} / ${fmt(d)}`;
    el('osd-progress').style.width = d ? `${(video.currentTime / d) * 100}%` : '0';
    const b = video.buffered;
    if (d && b.length) el('osd-buffer').style.width = `${(b.end(b.length - 1) / d) * 100}%`;
  }

  function info() {
    const parts = [];
    if (video.videoWidth) parts.push(`${video.videoWidth}×${video.videoHeight}`);
    const tracks = video.audioTracks;
    if (tracks && tracks.length > 1) {
      for (let i = 0; i < tracks.length; i++) {
        if (tracks[i].enabled) parts.push(`Audio ${i + 1}/${tracks.length} ${tracks[i].language || tracks[i].label || ''}`.trim());
      }
    }
    el('osd-info').textContent = parts.join(' · ');
  }

  function seek(delta) {
    if (!isFinite(video.duration)) return;
    video.currentTime = Math.min(Math.max(0, video.currentTime + delta), video.duration - 1);
    showOsd();
  }

  function cycleAudio() {
    const tracks = video.audioTracks;
    if (!tracks || tracks.length < 2) {
      App.toast('Only one audio track');
      return;
    }
    let cur = 0;
    for (let i = 0; i < tracks.length; i++) if (tracks[i].enabled) cur = i;
    const next = (cur + 1) % tracks.length;
    for (let i = 0; i < tracks.length; i++) tracks[i].enabled = i === next;
    info();
    showOsd();
  }

  function togglePlay() {
    if (video.paused) video.play().catch(() => {});
    else video.pause();
    showOsd();
  }

  function keepAlive() {
    if (!stopKeepAlive) {
      stopKeepAlive = Luna.subscribe(Luna.SERVICE + 'keepAlive', {}, () => {});
    }
  }

  function releaseKeepAlive() {
    if (stopKeepAlive) stopKeepAlive();
    stopKeepAlive = null;
  }

  function play(url, title, closeCb) {
    open = true;
    onClose = closeCb;
    root.hidden = false;
    spinner.hidden = false;
    el('osd-title').textContent = title;
    el('osd-info').textContent = '';
    keepAlive();
    video.src = url;
    video.play().catch(() => {});
    showOsd(5000);
  }

  function close() {
    if (!open) return;
    open = false;
    video.pause();
    video.removeAttribute('src');
    video.load();
    root.hidden = true;
    releaseKeepAlive();
    if (onClose) onClose();
  }

  video.addEventListener('timeupdate', update);
  video.addEventListener('progress', update);
  video.addEventListener('waiting', () => (spinner.hidden = false));
  video.addEventListener('seeking', () => (spinner.hidden = false));
  video.addEventListener('playing', () => {
    spinner.hidden = true;
    showOsd();
  });
  video.addEventListener('canplay', () => (spinner.hidden = true));
  video.addEventListener('loadedmetadata', info);
  video.addEventListener('pause', () => showOsd());
  video.addEventListener('ended', close);
  video.addEventListener('error', () => {
    if (!open) return;
    const e = video.error;
    const codes = { 1: 'aborted', 2: 'network error', 3: 'decode error', 4: 'format not supported' };
    App.toast(`Cannot play: ${(e && codes[e.code]) || 'unknown error'}`, true);
    close();
  });

  /** Returns true when the key was consumed by the player. */
  function handleKey(e) {
    if (!open) return false;
    switch (e.keyCode) {
      case 13: // OK
      case 415: // Play
      case 19: // Pause
      case 463: // Play/Pause
        if (e.keyCode === 415) video.play().catch(() => {});
        else if (e.keyCode === 19) video.pause();
        else togglePlay();
        showOsd();
        break;
      case 37: seek(-10); break;
      case 39: seek(10); break;
      case 38: seek(60); break;
      case 40: seek(-60); break;
      case 417: seek(30); break; // FF
      case 412: seek(-30); break; // RW
      case 405: cycleAudio(); break; // Yellow
      case 461: // Back
      case 413: // Stop
      case 27:
      case 8:
        close();
        break;
      default:
        showOsd();
        return false;
    }
    e.preventDefault();
    return true;
  }

  /** Experimental: asks the built-in media player app to play `url`, with an optional subtitle URL. */
  async function playExternal(url, title, subtitleUrl) {
    if (!Luna.onWebOS) throw new Error('system player is only available on webOS');
    const payload = [{
      fullPath: url,
      artist: '',
      subtitle: subtitleUrl || '',
      dlnaInfo: { flagVal: 4096, cleartextSize: '-1', contentLength: '-1', opVal: 1, protocolInfo: 'http-get:*:video/*:*', duration: 0 },
      mediaType: 'VIDEO',
      thumbnail: '',
      deviceType: 'DMR',
      album: '',
      fileName: title,
      lastPlayPosition: -1,
    }];
    let lastErr;
    for (const id of SYSTEM_PLAYERS) {
      try {
        keepAlive();
        await Luna.call('luna://com.webos.applicationManager/launch', { id, params: { payload } });
        return id;
      } catch (err) {
        lastErr = err;
      }
    }
    throw lastErr || new Error('no system player found');
  }

  return { play, close, handleKey, playExternal, isOpen: () => open, releaseKeepAlive };
})();
