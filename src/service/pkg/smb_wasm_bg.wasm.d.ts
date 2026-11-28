/* tslint:disable */
/* eslint-disable */
export const memory: WebAssembly.Memory;
export const __wbg_smbclient_free: (a: number, b: number) => void;
export const smbclient_close: (a: number, b: number) => number;
export const smbclient_connectionClosed: (a: number) => void;
export const smbclient_echo: (a: number) => number;
export const smbclient_feed: (a: number, b: number, c: number) => [number, number];
export const smbclient_isReady: (a: number) => number;
export const smbclient_listDir: (a: number, b: number, c: number, d: number) => number;
export const smbclient_listShares: (a: number) => number;
export const smbclient_login: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => number;
export const smbclient_logoff: (a: number) => number;
export const smbclient_maxReadSize: (a: number) => number;
export const smbclient_new: (a: number, b: number, c: any, d: number) => number;
export const smbclient_open: (a: number, b: number, c: number, d: number) => number;
export const smbclient_pollCompletion: (a: number) => any;
export const smbclient_read: (a: number, b: number, c: number, d: number) => number;
export const smbclient_takeOutgoing: (a: number) => any;
export const smbclient_treeConnect: (a: number, b: number, c: number) => number;
export const smbclient_treeDisconnect: (a: number, b: number) => number;
export const __wbindgen_malloc: (a: number, b: number) => number;
export const __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
export const __wbindgen_free: (a: number, b: number, c: number) => void;
export const __wbindgen_exn_store: (a: number) => void;
export const __externref_table_alloc: () => number;
export const __wbindgen_externrefs: WebAssembly.Table;
export const __wbindgen_start: () => void;
