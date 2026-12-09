// All phrases below are published public fixtures. NEVER fund these addresses.
// This helper never accepts user input or reads the application wallet.
import { mnemonicToPrivateKey, mnemonicValidate, mnemonicWordList, deriveEd25519Path, keyPairFromSeed } from '@ton/crypto';
import { WalletContractV4, WalletContractV5R1 } from '@ton/ton';
import { pbkdf2Sync, createHash } from 'node:crypto';
import { writeFileSync } from 'node:fs';

const fixtures = [
  { name: 'public-bip39-12-zero-entropy', scheme: 'bip39', phrase: 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about' },
  { name: 'public-bip39-24-zero-entropy', scheme: 'bip39', phrase: 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art' },
  { name: 'public-ton-crypto-vector', scheme: 'ton', phrase: 'dose ice enrich trigger test dove century still betray gas diet dune use other base gym mad law immense village world example praise game' },
];
const output = [];
for (const fixture of fixtures) {
  let keyPair;
  if (fixture.scheme === 'ton') {
    if (!await mnemonicValidate(fixture.phrase.split(' '))) throw new Error('Invalid public TON fixture');
    keyPair = await mnemonicToPrivateKey(fixture.phrase.split(' '));
  } else {
    const seed = pbkdf2Sync(fixture.phrase.normalize('NFKD'), 'mnemonic', 2048, 64, 'sha512');
    const child = await deriveEd25519Path(seed, [44, 607, 0]);
    keyPair = keyPairFromSeed(child);
    seed.fill(0);
    child.fill(0);
  }
  const v4 = WalletContractV4.create({ workchain: 0, publicKey: keyPair.publicKey });
  const v5 = WalletContractV5R1.create({ publicKey: keyPair.publicKey });
  output.push({ ...fixture, publicKey: keyPair.publicKey.toString('hex'), v4r2: { address: v4.address.toString({ bounceable: false, testOnly: false, urlSafe: true }), rawAddress: v4.address.toRawString() }, v5r1: { address: v5.address.toString({ bounceable: false, testOnly: false, urlSafe: true }), rawAddress: v5.address.toRawString() } });
  keyPair.secretKey.fill(0);
}
// Fixed public, deliberately ambiguous 24-word vector. The entropy is deterministically
// public, not from a wallet; this protects import from silently selecting a wrong scheme.
let ambiguousPhrase;
for (let counter = 0; counter < 10000; counter++) {
  const entropy = createHash('sha256').update(`DODGED PUBLIC ambiguity fixture ${counter}`).digest();
  const bits = [...entropy, createHash('sha256').update(entropy).digest()[0]].map(byte => byte.toString(2).padStart(8, '0')).join('');
  const words = bits.match(/.{11}/g).map(word => mnemonicWordList[parseInt(word, 2)]);
  if (await mnemonicValidate(words)) { ambiguousPhrase = words.join(' '); break; }
}
if (!ambiguousPhrase) throw new Error('Could not construct public ambiguity fixture');
writeFileSync(new URL('../../tests/public-vectors.json', import.meta.url), JSON.stringify({ warning: 'PUBLIC TEST PHRASES. NEVER FUND. No user secret is used.', reference: { crypto: '@ton/crypto@3.3.0', ton: '@ton/ton@16.3.0', bip39: 'BIP39 PBKDF2-HMAC-SHA512, empty passphrase, SLIP0010 path m/44\'/607\'/0\'' }, vectors: output, ambiguousPhrase }, null, 2) + '\n');
console.log(`Wrote ${output.length} public compatibility vectors; no secret values printed.`);
