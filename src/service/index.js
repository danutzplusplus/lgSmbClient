// webOS JS service entry point: exposes api.js as luna methods on
// luna://com.dpp.smbexplorer.service/<method>.
'use strict';

const Service = require('webos-service');
const pkgInfo = require('./package.json');
const api = require('./api');

const service = new Service(pkgInfo.name);

function respondError(message, err) {
    message.respond({
        returnValue: false,
        errorCode: err.code || (err.ntstatus !== undefined ? err.ntstatus : -1),
        errorText: err.message,
    });
}

Object.keys(api).forEach((method) => {
    service.register(method, (message) => {
        api[method](message.payload || {})
            .then((result) => message.respond(Object.assign({ returnValue: true }, result)))
            .catch((err) => respondError(message, err));
    });
});

// While the app holds this subscription (e.g. during playback, including
// hand-off to the system player), webOS keeps the service process alive.
const keepAlive = new Map();
service.register(
    'keepAlive',
    (message) => {
        if (!message.isSubscription) {
            message.respond({ returnValue: true, subscribed: false });
            return;
        }
        const timer = setInterval(() => message.respond({ returnValue: true, alive: true }), 20000);
        keepAlive.set(message.uniqueToken, timer);
        message.respond({ returnValue: true, subscribed: true });
    },
    (message) => {
        clearInterval(keepAlive.get(message.uniqueToken));
        keepAlive.delete(message.uniqueToken);
    }
);
