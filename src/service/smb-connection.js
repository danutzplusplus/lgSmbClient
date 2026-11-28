// One TCP connection to an SMB server, driven by the Rust sans-IO client.
//
// The wasm client never touches the network: we write whatever it queues to
// the socket and feed it every received chunk, then resolve the promise of
// each operation it reports as finished.
'use strict';

const net = require('net');
const crypto = require('crypto');
const { SmbClient } = require('./pkg/smb_wasm.js');

const CONNECT_TIMEOUT_MS = 8000;
const OP_TIMEOUT_MS = 30000;

function smbError(c) {
    const err = new Error(c.error);
    err.reconnect = !!c.reconnect;
    if (c.ntstatus !== undefined) err.ntstatus = c.ntstatus;
    return err;
}

class SmbConnection {
    constructor(host, port) {
        this.host = host;
        this.port = port || 445;
        this.client = new SmbClient(host, (n) => crypto.randomBytes(n), 1024 * 1024);
        this.pending = new Map();
        this.socket = null;
        this.closed = false;
    }

    open() {
        return new Promise((resolve, reject) => {
            const socket = net.connect({ host: this.host, port: this.port });
            const timer = setTimeout(() => {
                socket.destroy(new Error(`timed out connecting to ${this.host}:${this.port}`));
            }, CONNECT_TIMEOUT_MS);
            socket.setNoDelay(true);
            socket.setKeepAlive(true, 30000);
            socket.once('connect', () => {
                clearTimeout(timer);
                this.socket = socket;
                resolve();
            });
            socket.on('data', (chunk) => this._onData(chunk));
            socket.on('error', (err) => {
                clearTimeout(timer);
                if (!this.socket) reject(err);
                this._onClose(err);
            });
            socket.on('close', () => this._onClose());
        });
    }

    get ready() {
        return !this.closed && this.client.isReady();
    }

    get maxReadSize() {
        return this.client.maxReadSize();
    }

    /** Runs `start(client) -> opId` and resolves with the completion object. */
    call(start) {
        if (this.closed) {
            const err = new Error('connection closed');
            err.reconnect = true;
            return Promise.reject(err);
        }
        const op = start(this.client);
        const promise = new Promise((resolve, reject) => {
            const timer = setTimeout(() => {
                this.pending.delete(op);
                const err = new Error('SMB request timed out');
                err.reconnect = true;
                reject(err);
                this.close();
            }, OP_TIMEOUT_MS);
            this.pending.set(op, { resolve, reject, timer });
        });
        this._flush();
        this._drain();
        return promise;
    }

    login(user, password, domain) {
        return this.call((c) => c.login(user || '', password || '', domain || ''));
    }

    close() {
        if (this.socket) this.socket.destroy();
        this._onClose();
    }

    _flush() {
        const out = this.client.takeOutgoing();
        if (out.length && this.socket && !this.closed) {
            this.socket.write(Buffer.from(out.buffer, out.byteOffset, out.length));
        }
    }

    _drain() {
        let c;
        while ((c = this.client.pollCompletion()) !== undefined) {
            const p = this.pending.get(c.op);
            if (!p) continue;
            this.pending.delete(c.op);
            clearTimeout(p.timer);
            if (c.error !== undefined) p.reject(smbError(c));
            else p.resolve(c);
        }
    }

    _onData(chunk) {
        const fatal = this.client.feed(chunk);
        this._flush();
        this._drain();
        if (fatal) {
            console.error(`smb: protocol error from ${this.host}: ${fatal}`);
            this.close();
        }
    }

    _onClose() {
        if (this.closed) return;
        this.closed = true;
        this.client.connectionClosed();
        this._drain();
        // Anything still pending was never known to the client.
        for (const [, p] of this.pending) {
            clearTimeout(p.timer);
            const err = new Error('connection closed');
            err.reconnect = true;
            p.reject(err);
        }
        this.pending.clear();
    }
}

module.exports = { SmbConnection };
