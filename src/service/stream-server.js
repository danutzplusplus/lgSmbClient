// Localhost HTTP server that turns SMB files into seekable video URLs.
//
// The TV's media pipeline (in-app <video> or the system player) cannot speak
// SMB, so each playable file gets a tokenised http://127.0.0.1 URL whose
// Range requests are translated into pipelined SMB READs.
'use strict';

const http = require('http');
const crypto = require('crypto');

const PREFERRED_PORT = 52345;
const PIPELINE_DEPTH = 4;
const MAX_CHUNK = 1024 * 1024;
const TOKEN_IDLE_MS = 30 * 60 * 1000;

const MIME = {
    mp4: 'video/mp4', m4v: 'video/mp4', mov: 'video/quicktime',
    mkv: 'video/x-matroska', webm: 'video/webm',
    ts: 'video/mp2t', m2ts: 'video/mp2t', mts: 'video/mp2t', tp: 'video/mp2t', trp: 'video/mp2t',
    avi: 'video/x-msvideo', wmv: 'video/x-ms-wmv', asf: 'video/x-ms-asf',
    mpg: 'video/mpeg', mpeg: 'video/mpeg', vob: 'video/mpeg', '3gp': 'video/3gpp',
    mp3: 'audio/mpeg', m4a: 'audio/mp4', aac: 'audio/aac', flac: 'audio/flac',
    wav: 'audio/wav', ogg: 'audio/ogg', opus: 'audio/ogg',
    jpg: 'image/jpeg', jpeg: 'image/jpeg', png: 'image/png', gif: 'image/gif',
    vtt: 'text/vtt', srt: 'text/plain',
};

let server = null;
let baseUrl = null;
let starting = null;
let activeResponses = 0;
// token -> entry; key(share|path|session) -> token
const entries = new Map();
const tokensByKey = new Map();

function mimeFor(path) {
    const ext = path.slice(path.lastIndexOf('.') + 1).toLowerCase();
    return MIME[ext] || 'application/octet-stream';
}

function listen(port) {
    return new Promise((resolve, reject) => {
        const s = http.createServer(handle);
        s.once('error', reject);
        s.listen(port, '127.0.0.1', () => resolve(s));
    });
}

async function start() {
    if (server) return baseUrl;
    if (!starting) {
        starting = listen(PREFERRED_PORT)
            .catch(() => listen(0))
            .then((s) => {
                server = s;
                baseUrl = `http://127.0.0.1:${s.address().port}`;
                return baseUrl;
            });
    }
    return starting;
}

class Entry {
    constructor(opts) {
        this.opts = opts;
        this.file = null;
        this.opening = null;
        this.lastUsed = Date.now();
    }

    async getFile() {
        if (this.file && this.file.conn.ready) return this.file;
        if (!this.opening) {
            this.opening = this.opts.openFile(this.opts.path).finally(() => {
                this.opening = null;
            });
        }
        this.file = await this.opening;
        return this.file;
    }

    /** Reads exactly [offset, offset+len) unless EOF; reopens once on a dead connection. */
    async readAt(offset, len) {
        for (let attempt = 0; ; attempt++) {
            const file = await this.getFile();
            try {
                const parts = [];
                let got = 0;
                while (got < len) {
                    const res = await file.conn.call((c) => c.read(file.handle, offset + got, len - got));
                    if (!res.data.length) break;
                    parts.push(Buffer.from(res.data.buffer, res.data.byteOffset, res.data.length));
                    got += res.data.length;
                }
                return parts.length === 1 ? parts[0] : Buffer.concat(parts, got);
            } catch (err) {
                if (!err.reconnect || attempt > 0) throw err;
                this.file = null;
            }
        }
    }

    /**
     * Entry for a subtitle file in the same SMB folder. Players that look
     * for subtitles next to the video request /s/<token>/<Movie>.srt.
     */
    sibling(name) {
        if (!this.siblings) this.siblings = new Map();
        let e = this.siblings.get(name);
        if (!e) {
            const dir = this.opts.path.slice(0, this.opts.path.lastIndexOf('/') + 1);
            e = new Entry(Object.assign({}, this.opts, { path: dir + name }));
            this.siblings.set(name, e);
        }
        return e;
    }

    close() {
        const f = this.file;
        this.file = null;
        if (f && f.conn.ready) f.conn.call((c) => c.close(f.handle)).catch(() => {});
        if (this.siblings) for (const e of this.siblings.values()) e.close();
    }
}

const SUBTITLE_EXT = ['srt', 'vtt', 'ass', 'ssa', 'smi', 'sub'];

/** Resolves the entry a request is for: the registered file or a subtitle beside it. */
function resolveEntry(entry, rawName) {
    if (!rawName) return entry;
    let name;
    try {
        name = decodeURIComponent(rawName);
    } catch (e) {
        return entry;
    }
    const own = entry.opts.path.slice(entry.opts.path.lastIndexOf('/') + 1);
    const ext = name.slice(name.lastIndexOf('.') + 1).toLowerCase();
    if (name === own || /[\\/]/.test(name) || !SUBTITLE_EXT.includes(ext)) return entry;
    return entry.sibling(name);
}

function parseRange(header, size) {
    const m = /^bytes=(\d*)-(\d*)$/.exec((header || '').trim());
    if (!m) return null;
    let start;
    let end;
    if (m[1] === '') {
        const suffix = Number(m[2]);
        start = Math.max(0, size - suffix);
        end = size - 1;
    } else {
        start = Number(m[1]);
        end = m[2] === '' ? size - 1 : Math.min(Number(m[2]), size - 1);
    }
    if (start > end || start >= size) return 'invalid';
    return { start, end };
}

function waitDrain(res) {
    return new Promise((resolve) => {
        const done = () => {
            res.removeListener('drain', done);
            res.removeListener('close', done);
            resolve();
        };
        res.once('drain', done);
        res.once('close', done);
    });
}

async function pipeRange(entry, file, start, end, res) {
    const chunk = Math.min(file.conn.maxReadSize || MAX_CHUNK, MAX_CHUNK);
    let aborted = false;
    res.once('close', () => {
        aborted = true;
    });
    const inflight = [];
    let next = start;
    const issue = () => {
        while (!aborted && inflight.length < PIPELINE_DEPTH && next <= end) {
            const len = Math.min(chunk, end - next + 1);
            const p = entry.readAt(next, len);
            p.catch(() => {});
            inflight.push(p);
            next += len;
        }
    };
    issue();
    while (inflight.length && !aborted) {
        const data = await inflight.shift();
        if (aborted) break;
        if (!data.length) break;
        issue();
        if (!res.write(data)) await waitDrain(res);
    }
    res.end();
}

async function handle(req, res) {
    const m = /^\/s\/([0-9a-f]+)(?:\/(.*))?$/.exec(req.url.split('?')[0]);
    const owner = m && entries.get(m[1]);
    if (!owner || (req.method !== 'GET' && req.method !== 'HEAD')) {
        res.writeHead(404, { 'Content-Type': 'text/plain' });
        res.end('not found');
        return;
    }
    const entry = resolveEntry(owner, m[2]);
    owner.lastUsed = Date.now();
    activeResponses++;
    res.once('close', () => {
        activeResponses--;
        owner.lastUsed = Date.now();
    });
    try {
        const file = await entry.getFile();
        const size = file.size;
        const headers = {
            'Content-Type': mimeFor(entry.opts.path),
            'Accept-Ranges': 'bytes',
            'Access-Control-Allow-Origin': '*',
            'Cache-Control': 'no-store',
        };
        const range = req.headers.range ? parseRange(req.headers.range, size) : null;
        if (range === 'invalid') {
            res.writeHead(416, Object.assign(headers, { 'Content-Range': `bytes */${size}` }));
            res.end();
            return;
        }
        const start = range ? range.start : 0;
        const end = range ? range.end : size - 1;
        headers['Content-Length'] = String(size === 0 ? 0 : end - start + 1);
        if (range) headers['Content-Range'] = `bytes ${start}-${end}/${size}`;
        res.writeHead(range ? 206 : 200, headers);
        if (req.method === 'HEAD' || size === 0) {
            res.end();
            return;
        }
        await pipeRange(entry, file, start, end, res);
    } catch (err) {
        console.error(`stream: ${entry.opts.path}: ${err.message}`);
        if (!res.headersSent) {
            const missing = (err.ntstatus >>> 0) === 0xc0000034; // STATUS_OBJECT_NAME_NOT_FOUND
            res.writeHead(missing ? 404 : 502, { 'Content-Type': 'text/plain' });
            res.end(err.message);
        } else {
            res.destroy(err);
        }
    }
}

/** Returns a playable URL for an SMB file, reusing the token for repeat requests. */
async function register(opts) {
    const base = await start();
    const key = [opts.sessionId, opts.share, opts.path].join('|');
    let token = tokensByKey.get(key);
    if (!token || !entries.has(token)) {
        token = crypto.randomBytes(12).toString('hex');
        entries.set(token, new Entry(opts));
        tokensByKey.set(key, token);
    } else {
        entries.get(token).opts = opts;
    }
    // A readable file name helps players that guess the format from the URL.
    const name = encodeURIComponent(opts.path.split(/[\\/]/).pop());
    return `${base}/s/${token}/${name}`;
}

function isStreaming() {
    return activeResponses > 0;
}

setInterval(() => {
    const now = Date.now();
    for (const [token, e] of entries) {
        if (now - e.lastUsed > TOKEN_IDLE_MS && !isStreaming()) {
            e.close();
            entries.delete(token);
            for (const [k, t] of tokensByKey) if (t === token) tokensByKey.delete(k);
        }
    }
}, 60 * 1000).unref();

module.exports = { register, isStreaming, start, parseRange };
