import { Resolver } from 'node:dns/promises';
import { performance } from 'node:perf_hooks';

const args = process.argv.slice(2);
let server = '127.0.0.1';
let qtype = 'A';
const domains = [];
for (const a of args) {
  if (a.startsWith('--server=')) server = a.slice(9);
  else if (a.startsWith('--type=')) qtype = a.slice(7).toUpperCase();
  else domains.push(a);
}
const resolver = new Resolver({ timeout: 3000, tries: 1 });
resolver.setServers([server]);
const results = [];
for (const domain of domains) {
  const started = performance.now();
  let records = [];
  let error = null;
  try {
    records = qtype === 'AAAA' ? await resolver.resolve6(domain) : await resolver.resolve4(domain);
  } catch (err) {
    error = `${err.code || 'ERR'}: ${err.message}`;
  }
  results.push({ domain, ms: Math.round((performance.now() - started) * 10) / 10, records, error });
}
console.log(JSON.stringify({ server, qtype, results }));
