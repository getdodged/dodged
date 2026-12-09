// The testnet fixtures of the family after a redeploy: the curator list and the launcher release
// (published twice so that it is release 2, as the curator's `approve` says), allocated right after
// the records of contracts/scripts/e2e-testnet.mjs (run it first; the numbers — the table of
// docs/testnet-state.md). Record A also gets a pending price of 0.15 GRAM (the scenario clears
// its own by the freeze), so that the recorded vectors of the launcher hold a price change in its
// delay (§3.7).
// TESTNET ONLY, through contracts/scripts/_testnet.mjs (the mnemonic is read there and nowhere
// else). Writes the keys `curatorFixture`, `launcherFixture` and `pendingPriceFixture` of
// contracts/.deploy/open-1-testnet.json. Idempotent: what is published is not published again.
//
//   node publish.mjs keys                                           the GameKeys of A, B, curator, launcher for rekey.py
//   node publish.mjs <curator manifestHash> <launcher manifestHash>   the hashes rekey.py prints
import { readFileSync } from 'node:fs';

const CONTRACTS = new URL('../../contracts/', import.meta.url);
const { OP, TERMS_DELAY, gameAddress, parseGame, parseRoot, publishBody, registerBody, setPriceBody } = await import(new URL('lib/family.mjs', CONTRACTS).href);
const T = await import(new URL('scripts/_testnet.mjs', CONTRACTS).href);

if (T.DRY) throw new Error('testnet only');
const { family, root, usdRate } = T.loadFamily();
const rec0 = T.loadRecord();
const e2eIds = Object.values(rec0.e2e?.games ?? {}).map((g) => Number(g.gameId)).filter((n) => Number.isInteger(n) && n > 0);
if (!e2eIds.length) throw new Error('сначала contracts/scripts/e2e-testnet.mjs');
const lastE2e = BigInt(Math.max(...e2eIds));
const aId = BigInt(rec0.e2e?.games?.A?.gameId ?? 1);
const bId = BigInt(rec0.e2e?.games?.B?.gameId ?? 2);
const curatorId = BigInt(rec0.curatorFixture?.gameId ?? lastE2e + 1n);
const launcherId = BigInt(rec0.launcherFixture?.gameId ?? curatorId + 1n);
if (process.argv[2] === 'keys') {
  console.log([aId, bId, curatorId, launcherId].map((id) => gameAddress(root, id).hash.toString('hex')).join(' '));
  process.exit(0);
}
const [CURATOR, LAUNCHER] = process.argv.slice(2);
if (!/^[0-9a-f]{64}$/.test(CURATOR ?? '') || !/^[0-9a-f]{64}$/.test(LAUNCHER ?? '')) throw new Error('usage: keys | <curator hash> <launcher hash>');
const { main } = await T.openWallets({ main: 0 });
const mainId = BigInt('0x' + main.address.hash.toString('hex'));

// A record keeps its deposit, at least the rent ahead of a record; StoreRoot takes what it lacks of
// its keep, at most its rent ahead; the rest comes back as Excess from the new record.
const REGISTER_VALUE = (await T.registerValue(family)).value;
const SERVICE_VALUE = 50_000_000n;
let qn = 0n;
const nextQuery = () => BigInt(Math.floor(Date.now() / 1000)) * 1000n + (qn++ % 1000n);

async function run(label, msg) {
  const before = await T.balanceOf(main.address);
  const tx = await main.send([{ bounce: true, ...msg }]);
  const t = await T.trace(tx, main.address, [main.address]);
  const rows = T.measure(t).rows;
  for (const r of rows) {
    console.log(`  ${label}: ${r.msg} exit ${r.exit} action ${r.action}  ${T.txLink(r.hash)}`);
    if (r.exit !== 0 || r.action !== 0) throw new Error(`${label} failed`);
  }
  const spent = before - (await T.balanceOf(main.address));
  return { t, rows, tx: T.txLink(tx.hash().toString('hex')), spent: spent.toString() };
}

// Record `gameId`, registered now unless it is there: price 0, no invoices, every key the deployer.
async function record(gameId) {
  const sale = gameAddress(root, gameId);
  const count = parseRoot((await T.getState(root)).data).gameCount;
  if (count > gameId) {
    const m = parseGame((await T.getState(sale)).data).mutable;
    if (!m || m.price !== 0n || m.invoiceKey !== 0n || m.keys.publisher !== mainId || m.keys.sellerPayout !== mainId) {
      throw new Error(`record №${gameId} already exists with another configuration (not a fixture record of main)`);
    }
    return sale;
  }
  if (count !== gameId) throw new Error(`the next gameId is ${count}, not ${gameId} (run npm run e2e:testnet first)`);
  const keys = { publisher: main.address, guardian: main.address, sellerPayout: main.address };
  const r = await run(`Register №${gameId}`, { to: root, value: REGISTER_VALUE, body: registerBody({ queryId: nextQuery(), price: 0n, usdRate, invoiceKey: 0n, keys }) });
  if (!r.t.toWallets.some((d) => d.op === OP.Excess && d.from.equals(sale))) throw new Error('no Excess from the new record');
  return sale;
}

async function publish(sale, manifestHash) {
  const r = await run(`Publish ${manifestHash.slice(0, 8)}`, { to: sale, value: SERVICE_VALUE, body: publishBody({ queryId: nextQuery(), manifestHash: BigInt('0x' + manifestHash) }) });
  const c = parseGame((await T.getState(sale)).data).mutable.current;
  const txNow = r.rows.find((row) => row.account === sale.toRawString() && row.msg === 'Publish')?.now;
  if (c?.manifestHash !== BigInt('0x' + manifestHash) || (txNow !== undefined && c.activationAt !== txNow)) throw new Error('the release is not as published');
  return { ...c, tx: r.tx };
}

const current = async (sale) => parseGame((await T.getState(sale)).data).mutable.current;
const published = (c, hash) => c && c.manifestHash === BigInt('0x' + hash);
function save(key, value) {
  const file = T.loadRecord();                    // the file is shared: read it again, change one key
  file[key] = value;
  T.saveRecord(file);
}

const curator = await record(curatorId);
const launcher = await record(launcherId);
// At most two publications: a fresh record becomes release 2. The curator's `approve` names the
// number this prints (rekey.py takes it), so the launcher goes first when the number is not 2.
const launched = (c) => (c?.releaseId ?? 0) >= 2 && published(c, LAUNCHER);
let release = await current(launcher);
for (let i = 0; i < 2 && !launched(release); i++) release = await publish(launcher, LAUNCHER);
if (!launched(release)) throw new Error('the launcher record is not at release 2 or later of the given hash');
save('launcherFixture', { gameId: Number(launcherId), gameKey: launcher.hash.toString('hex'), manifestHash: LAUNCHER, releaseId: release.releaseId, activationAt: release.activationAt, tx: release.tx,
  files: 'launcher/src-tauri/src/core/updater/testnet/{manifest.json,content.json,source.json,dodged.exe,source/}' });
const approved = JSON.parse(readFileSync(new URL('../../launcher/src-tauri/src/catalog/testnet/list.json', import.meta.url), 'utf8'))
  .labels.find((l) => l.target === launcher.hash.toString('hex'))?.release;
if (approved !== release.releaseId) throw new Error(`the curator list approves release ${approved}, the launcher record is at ${release.releaseId}: run rekey.py with ${release.releaseId} and publish its curator hash`);
let list = await current(curator);
if (!published(list, CURATOR)) list = await publish(curator, CURATOR);
save('curatorFixture', { gameId: Number(curatorId), gameKey: curator.hash.toString('hex'), manifestHash: CURATOR, releaseId: list.releaseId, activationAt: list.activationAt, tx: list.tx,
  files: 'launcher/src-tauri/src/catalog/testnet/{manifest.json,list.json}' });
const PENDING_PRICE = 150_000_000n;
const a = gameAddress(root, aId);
let pending = parseGame((await T.getState(a)).data).mutable.pendingPrice;
if (!pending) {
  const r = await run('SetPrice A', { to: a, value: SERVICE_VALUE, body: setPriceBody({ queryId: nextQuery(), price: PENDING_PRICE, usdRate }) });
  const txNow = r.rows.find((row) => row.account === a.toRawString() && row.msg === 'SetPrice')?.now;
  pending = parseGame((await T.getState(a)).data).mutable.pendingPrice;
  if (pending?.price !== PENDING_PRICE || (txNow !== undefined && pending.activationAt !== txNow + TERMS_DELAY)) throw new Error('the pending price is not as set');
}
save('pendingPriceFixture', { gameId: Number(aId), price: pending.price.toString(), activationAt: pending.activationAt });
console.log(JSON.stringify({ curator: { gameId: Number(curatorId), key: curator.hash.toString('hex'), ...list }, launcher: { gameId: Number(launcherId), key: launcher.hash.toString('hex'), ...release }, pendingPrice: pending },
  (_, v) => (typeof v === 'bigint' ? v.toString() : v), 2));
