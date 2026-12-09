// The deployer wallet signs a `ton://transfer` link of the launcher («Подписать на другом
// устройстве»), as a wallet app on another device would: the address, the amount and the body are
// taken from the link as they are, nothing is rebuilt here. For the stands of the launcher whose
// records name the deployer as the guardian (`testnet_b19_…` in launcher/src-tauri/src/publish).
// TESTNET ONLY, through contracts/scripts/_testnet.mjs (the mnemonic is read there and nowhere
// else). Refuses a link that is not of testnet or asks for more than 0.2 GRAM.
//
//   node send-link.mjs "ton://transfer/<address>?amount=<nanoGRAM>&bin=<body>"
import { createRequire } from 'node:module';

const CONTRACTS = new URL('../../contracts/', import.meta.url);
const { Address, Cell } = createRequire(new URL('package.json', CONTRACTS))('@ton/core');
const T = await import(new URL('scripts/_testnet.mjs', CONTRACTS).href);

if (T.DRY) throw new Error('testnet only');
const url = new URL(process.argv[2] ?? '');
if (url.protocol !== 'ton:' || url.hostname !== 'transfer') throw new Error('usage: send-link.mjs "ton://transfer/<address>?amount=…&bin=…"');
const { address: to, isTestOnly } = Address.parseFriendly(url.pathname.slice(1));
if (!isTestOnly) throw new Error('the address of the link is not a testnet address');
const value = BigInt(url.searchParams.get('amount') ?? '0');
if (value <= 0n || value > 200_000_000n) throw new Error('the amount must be above 0 and at most 0.2 GRAM');
const bin = url.searchParams.get('bin');
if (!bin) throw new Error('the link has no body');
const body = Cell.fromBoc(Buffer.from(bin, 'base64url'))[0];

const { main } = await T.openWallets({ main: 0 });
const tx = await main.send([{ to, value, body, bounce: true }]);
const t = await T.trace(tx, main.address, [main.address]);
for (const r of T.measure(t).rows) {
  console.log(`  ${r.msg} exit ${r.exit} action ${r.action}  ${T.txLink(r.hash)}`);
  if (r.exit !== 0 || r.action !== 0) throw new Error('the message of the link failed');
}
console.log(`sent ${T.grams(value)} GRAM to ${T.friendly(to)}; deployer ${T.grams(await T.balanceOf(main.address))} GRAM`);
process.exit(0);
