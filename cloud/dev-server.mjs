// Serves worker.js over HTTP on this machine, on node:sqlite, for the tests and for trying it out.
// node cloud/dev-server.mjs --token T [--db FILE]
import { createServer } from 'node:http';
import { readFileSync } from 'node:fs';
import { parseArgs } from 'node:util';
import worker from './worker.js';
import { d1 } from './d1-shim.mjs';

const { values } = parseArgs({ options: { token: { type: 'string' }, db: { type: 'string' } } });
if (!values.token) {
  console.error('usage: node cloud/dev-server.mjs --token T [--db FILE]');
  process.exit(2);
}

const DB = d1(values.db ?? ':memory:');
DB.exec(readFileSync(new URL('./schema.sql', import.meta.url), 'utf8'));
const env = { DB, CLIO_TOKEN: values.token };

const server = createServer(async (req, res) => {
  const chunks = [];
  for await (const c of req) chunks.push(c);
  const url = new URL(req.url, 'http://127.0.0.1');
  const send = (r) => res.writeHead(r.status, Object.fromEntries(r.headers));
  try {
    // Only here: the rows of a table, so a test can compare them.
    const dump = /^\/__dump\/([a-z_]+)$/.exec(url.pathname);
    let response;
    if (req.method === 'GET' && dump) {
      response = Response.json(
        (await DB.prepare(`SELECT * FROM ${dump[1]} ORDER BY 1`).all()).results,
      );
    } else {
      const noBody = req.method === 'GET' || req.method === 'HEAD';
      response = await worker.fetch(
        new Request(url, { method: req.method, headers: req.headers, body: noBody ? undefined : Buffer.concat(chunks) }),
        env,
      );
    }
    send(response);
    res.end(Buffer.from(await response.arrayBuffer()));
  } catch (e) {
    res.writeHead(500, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ error: String(e?.message ?? e) }));
  }
});

server.listen(0, '127.0.0.1', () => {
  console.log(`listening http://127.0.0.1:${server.address().port}`);
});
