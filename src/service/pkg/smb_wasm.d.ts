/* tslint:disable */
/* eslint-disable */

export class SmbClient {
    free(): void;
    [Symbol.dispose](): void;
    close(handle: number): number;
    connectionClosed(): void;
    echo(): number;
    /**
     * Feeds socket bytes. Returns an error string when the connection is
     * corrupt (all pending ops are then failed), otherwise undefined.
     */
    feed(data: Uint8Array | number[]): string | undefined;
    isReady(): boolean;
    listDir(tree: number, path: string): number;
    listShares(): number;
    login(user: string, password: string, domain: string): number;
    logoff(): number;
    maxReadSize(): number;
    /**
     * `server` is the host used in UNC paths; `randomFill(n)` returns n
     * secure random bytes as a Uint8Array.
     */
    constructor(server: string, random_fill: Function, max_read_chunk?: number | null);
    open(tree: number, path: string): number;
    /**
     * Next finished operation as a plain object, or undefined.
     */
    pollCompletion(): any;
    /**
     * `offset` is a JS number (exact up to 2^53, i.e. 8 PiB).
     */
    read(handle: number, offset: number, len: number): number;
    /**
     * Framed bytes to write to the socket (empty when there is nothing).
     */
    takeOutgoing(): Uint8Array;
    treeConnect(share: string): number;
    treeDisconnect(tree: number): number;
}
