// Runs the service API on plain Node for development in a desktop browser:
// the app falls back to POST http://127.0.0.1:9900/luna/<method> when
// PalmServiceBridge is not available.
'use strict';

const http = require('http');
const api = require('./api');

const PORT = Number(process.env.DEV_PORT) || 9900;

http
    .createServer((req, res) => {
        const cors = {
            'Access-Control-Allow-Origin': '*',
            'Access-Control-Allow-Headers': 'Content-Type',
            'Content-Type': 'application/json',
        };
        if (req.method === 'OPTIONS') {
            res.writeHead(204, cors);
            res.end();
            return;
        }
        const m = /^\/luna\/(\w+)$/.exec(req.url);
        if (req.method !== 'POST' || !m || !Object.prototype.hasOwnProperty.call(api, m[1])) {
            res.writeHead(404, cors);
            res.end(JSON.stringify({ returnValue: false, errorText: 'unknown method' }));
            return;
        }
        let body = '';
        req.on('data', (d) => (body += d));
        req.on('end', () => {
            let params;
            try {
                params = body ? JSON.parse(body) : {};
            } catch (e) {
                params = {};
            }
            api[m[1]](params)
                .then((r) => Object.assign({ returnValue: true }, r))
                .catch((err) => ({ returnValue: false, errorCode: err.code || err.ntstatus || -1, errorText: err.message }))
                .then((r) => {
                    res.writeHead(200, cors);
                    res.end(JSON.stringify(r));
                });
        });
    })
    .listen(PORT, '127.0.0.1', () => console.log(`dev luna bridge on http://127.0.0.1:${PORT}/luna/<method>`));
