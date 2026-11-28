// Transport-independent service API. index.js exposes it over luna (webOS),
// dev-server.js over HTTP for browser development.
'use strict';

const crypto = require('crypto');
const { SmbConnection } = require('./smb-connection');
const streamServer = require('./stream-server');

const IDLE_CLOSE_MS = 10 * 60 * 1000;

// sessionId -> { opts, conn, connecting, trees: Map<share, treeId>, lastUsed }
const sessions = new Map();

function badRequest(message) {
    const err = new Error(message);
    err.code = 'BAD_REQUEST';
    return err;
}

function sessionKey(o) {
    return [o.host, o.port, o.domain, o.user].join('|');
}

async function connectSession(s) {
    if (s.conn && s.conn.ready) return s.conn;
    if (s.connecting) return s.connecting;
    s.connecting = (async () => {
        const conn = new SmbConnection(s.opts.host, s.opts.port);
        await conn.open();
        try {
            const info = await conn.login(s.opts.user, s.opts.password, s.opts.domain);
            s.info = { dialect: info.dialect, guest: info.guest, signing: info.signing };
        } catch (err) {
            conn.close();
            throw err;
        }
        if (s.conn) s.conn.close();
        s.conn = conn;
        s.trees = new Map();
        return conn;
    })();
    try {
        return await s.connecting;
    } finally {
        s.connecting = null;
    }
}

function getSession(sessionId) {
    const s = sessions.get(sessionId);
    if (!s) {
        const err = new Error('unknown session; connect again');
        err.code = 'NO_SESSION';
        throw err;
    }
    s.lastUsed = Date.now();
    return s;
}

/** Runs fn(conn) and retries once on a fresh connection if the old one died. */
async function withConn(s, fn) {
    try {
        return await fn(await connectSession(s));
    } catch (err) {
        if (!err.reconnect) throw err;
        if (s.conn) s.conn.close();
        return fn(await connectSession(s));
    }
}

async function treeFor(s, conn, share) {
    if (!share) throw badRequest('share is required');
    let tree = s.trees.get(share);
    if (tree === undefined) {
        tree = (await conn.call((c) => c.treeConnect(share))).tree;
        s.trees.set(share, tree);
    }
    return tree;
}

const api = {
    async connect(p) {
        if (!p.host) throw badRequest('host is required');
        const opts = {
            host: String(p.host).trim(),
            port: Number(p.port) || 445,
            user: p.user || '',
            password: p.password || '',
            domain: p.domain || '',
        };
        const key = sessionKey(opts);
        for (const [id, s] of sessions) {
            if (s.key === key) {
                s.opts = opts;
                s.lastUsed = Date.now();
                await connectSession(s);
                return Object.assign({ sessionId: id }, s.info);
            }
        }
        const s = { key, opts, conn: null, connecting: null, trees: new Map(), lastUsed: Date.now() };
        await connectSession(s);
        const sessionId = crypto.randomBytes(8).toString('hex');
        sessions.set(sessionId, s);
        return Object.assign({ sessionId }, s.info);
    },

    async listShares(p) {
        const s = getSession(p.sessionId);
        const res = await withConn(s, (conn) => conn.call((c) => c.listShares()));
        return { shares: res.shares };
    },

    async listDir(p) {
        const s = getSession(p.sessionId);
        const res = await withConn(s, async (conn) => {
            const tree = await treeFor(s, conn, p.share);
            return conn.call((c) => c.listDir(tree, p.path || '/'));
        });
        const entries = res.entries.filter((e) => p.showHidden || (!e.hidden && e.name[0] !== '.'));
        return { entries };
    },

    async getStreamUrl(p) {
        const s = getSession(p.sessionId);
        if (!p.path) throw badRequest('path is required');
        const url = await streamServer.register({
            sessionId: p.sessionId,
            share: p.share,
            path: p.path,
            openFile: (path) =>
                withConn(s, async (conn) => {
                    const tree = await treeFor(s, conn, p.share);
                    const res = await conn.call((c) => c.open(tree, path));
                    return { conn, handle: res.handle, size: res.size };
                }),
        });
        return { url };
    },

    async disconnect(p) {
        const s = sessions.get(p.sessionId);
        if (s) {
            sessions.delete(p.sessionId);
            if (s.conn) s.conn.close();
        }
        return {};
    },

    async ping() {
        return { sessions: sessions.size, time: Date.now() };
    },
};

// LG advises against long-lived service resources; drop idle connections.
setInterval(() => {
    const now = Date.now();
    for (const [, s] of sessions) {
        if (s.conn && now - s.lastUsed > IDLE_CLOSE_MS && !streamServer.isStreaming()) {
            s.conn.close();
            s.conn = null;
        }
    }
}, 60 * 1000).unref();

module.exports = api;
