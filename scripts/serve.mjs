#!/usr/bin/env node
// Serve docs/ for local viewing. Audio worklets and wasm need http, not file://.
// Node standard library only. Usage: node scripts/serve.mjs [port] [host] [cert.pem key.pem]
// The host defaults to 127.0.0.1. On any other address a browser gives the page no audio
// worklet over plain http (not a secure context): pass a certificate and its key to serve
// https. A self-signed pair will do, once the browser has been told to accept it:
//   openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj /CN=<host> \
//     -addext subjectAltName=IP:<host> -keyout key.pem -out cert.pem
import { createServer } from 'node:http';
import { createServer as createSecureServer } from 'node:https';
import { readFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { extname, join, normalize, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(fileURLToPath(new URL('../docs', import.meta.url)));
const port = Number(process.argv[2] || 8000);
const host = process.argv[3] || '127.0.0.1';
const [cert, key] = process.argv.slice(4);
const secure = cert && key ? { cert: readFileSync(cert), key: readFileSync(key) } : null;
const types = {
  '.html': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.wasm': 'application/wasm',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
};

const handler = async (req, res) => {
  try {
    let path = decodeURIComponent(req.url.split(/[?#]/)[0]);
    if (path.endsWith('/')) path += 'index.html';
    const file = normalize(join(root, path));
    // Never serve anything outside docs/.
    if (file !== root && !file.startsWith(root + sep)) throw new Error('outside root');
    const body = await readFile(file);
    res.writeHead(200, { 'content-type': types[extname(file)] || 'application/octet-stream', 'cache-control': 'no-store' });
    res.end(body);
  } catch {
    res.writeHead(404, { 'content-type': 'text/plain' });
    res.end('not found\n');
  }
};
const server = secure ? createSecureServer(secure, handler) : createServer(handler);
server.listen(port, host, () => console.log('serving docs/ at ' + (secure ? 'https' : 'http') + '://' + host + ':' + port + '/'));
