<div align="center">
  <a href="https://getdodged.com/">
    <img src="site/brand/dodged-mark.svg" alt="DODGED" width="88" height="88">
  </a>
  <h1>DODGED</h1>
  <p><b>Open-source P2P desktop client for independent and open-source games on TON.</b></p>
  <p>
    <a href="https://getdodged.com/"><img src="https://img.shields.io/badge/Website-getdodged.com-0a84ff?style=flat-square" alt="Website"></a>
    <a href="https://github.com/getdodged/dodged/releases/latest"><img src="https://img.shields.io/badge/Release-v0.1.30-10b981?style=flat-square" alt="Release v0.1.30"></a>
    <img src="https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078d4?style=flat-square" alt="Windows 10/11 x64">
    <a href="#ton-mainnet-smart-contracts"><img src="https://img.shields.io/badge/Network-TON%20Mainnet-0098ea?style=flat-square" alt="TON Mainnet"></a>
    <a href="LICENSE-APACHE"><img src="https://img.shields.io/badge/License-Apache--2.0%20%2F%20MIT-6366f1?style=flat-square" alt="License"></a>
  </p>
</div>

Players download games peer-to-peer and pay creators straight to their wallets — with no central file servers, middlemen, or store gatekeepers.

---

## Download

Download **`dodged.exe`** (~34 MB, Windows 10 / 11 x64) from [**GitHub Releases**](https://github.com/getdodged/dodged/releases/latest) or [**getdodged.com**](https://getdodged.com/) and run it — it installs automatically and updates itself after first launch.

> [!NOTE]
> Open-source build without a paid Microsoft signing certificate yet. If Windows SmartScreen prompts on first launch, click **More info → Run anyway**, or verify the file with the independent scan reports below.

### Independent File Scans (`v0.1.30`)

[![VirusTotal](https://img.shields.io/badge/Scan-VirusTotal-3b61ff?style=for-the-badge)](https://www.virustotal.com/gui/file/68e5b2a2d94df8d7c8434072b59ffa35042bf6657cec8e560dc2a63ff6069a60)
[![Hybrid Analysis](https://img.shields.io/badge/Scan-Hybrid_Analysis-00b0d7?style=for-the-badge)](https://hybrid-analysis.com/sample/68e5b2a2d94df8d7c8434072b59ffa35042bf6657cec8e560dc2a63ff6069a60)
[![OPSWAT MetaDefender](https://img.shields.io/badge/Scan-OPSWAT_MetaDefender-1d5bbf?style=for-the-badge)](https://metadefender.com/results/hash/68E5B2A2D94DF8D7C8434072B59FFA35042BF6657CEC8E560DC2A63FF6069A60/overview)
[![Kaspersky OpenTIP](https://img.shields.io/badge/Scan-Kaspersky_OpenTIP-009982?style=for-the-badge)](https://opentip.kaspersky.com/68E5B2A2D94DF8D7C8434072B59FFA35042BF6657CEC8E560DC2A63FF6069A60/)

Direct links: [VirusTotal](https://www.virustotal.com/gui/file/68e5b2a2d94df8d7c8434072b59ffa35042bf6657cec8e560dc2a63ff6069a60) · [Hybrid Analysis](https://hybrid-analysis.com/sample/68e5b2a2d94df8d7c8434072b59ffa35042bf6657cec8e560dc2a63ff6069a60) · [OPSWAT MetaDefender](https://metadefender.com/results/hash/68E5B2A2D94DF8D7C8434072B59FFA35042BF6657CEC8E560DC2A63FF6069A60/overview) · [Kaspersky OpenTIP](https://opentip.kaspersky.com/68E5B2A2D94DF8D7C8434072B59FFA35042BF6657CEC8E560DC2A63FF6069A60/)

<details>
<summary>Checksums for <code>dodged.exe</code> (v0.1.30, 35,847,168 bytes)</summary>

- **SHA-256:** `68e5b2a2d94df8d7c8434072b59ffa35042bf6657cec8e560dc2a63ff6069a60`
- **BLAKE3:** `a1da68fa65888b2f6e6bdb08e14a4651b3c9edfd093a0d6021de03edc4cb91a5`
- **Authenticode PE SHA-256:** `3738270318819826cc6fa01bd11d81f31ca7cf34c4b8cbfacdbdd5e47d81d08b`
- **Source Tree SHA-256:** `ca4c0a1b846a1926812edffa13c2732d12f25d3e4cc568599794a954b6a888b2`

Verify in PowerShell:
```powershell
Get-FileHash .\dodged.exe -Algorithm SHA256
```
</details>

## Why DODGED

- **85%+ straight to creators** — smart contracts forward 85%–100% directly to the developer's wallet at purchase time, with no holds or manual review.
- **P2P downloads & fast updates** — files transfer peer-to-peer (with automatic relay fallback through NAT), and updates download only changed blocks when you choose to update.
- **Safe, isolated launch** — games run in a Windows sandbox without access to your personal files or wallet.
- **You choose what you see** — no built-in default catalog or central moderation; follow independent curators, browse new releases, or open game links directly.
- **Earn by seeding** — turn on seeding and set a payout wallet to receive a share of game sales and 30-day VIP support.
- **Simple publishing** — select your self-contained game folder (with any runtime DLLs next to its `.exe`) and publish right from the client with no review queue.

## TON Mainnet Smart Contracts

All payments and listings run on immutable TON smart contracts:

| Contract | Address | Explorer |
| --- | --- | --- |
| **StoreRoot** | `0:5bd7ed1b95a4eb1968607905e146a3124b601548b221ae7c3aa94dd25366207c` | [Tonviewer ↗](https://tonviewer.com/0:5bd7ed1b95a4eb1968607905e146a3124b601548b221ae7c3aa94dd25366207c) · [TONScan ↗](https://tonscan.org/address/0:5bd7ed1b95a4eb1968607905e146a3124b601548b221ae7c3aa94dd25366207c) |
| **Treasury** | `0:1c35db7f8bf94eac148289c2d392ce649c47161b428b7cc30c72926114730426` | [Tonviewer ↗](https://tonviewer.com/0:1c35db7f8bf94eac148289c2d392ce649c47161b428b7cc30c72926114730426) · [TONScan ↗](https://tonscan.org/address/0:1c35db7f8bf94eac148289c2d392ce649c47161b428b7cc30c72926114730426) |
| **Board** | `0:4ce8ab2ce6607b84faa3bf7e3e98e994011d923f3c1d5b22a79b33c011597b45` | [Tonviewer ↗](https://tonviewer.com/0:4ce8ab2ce6607b84faa3bf7e3e98e994011d923f3c1d5b22a79b33c011597b45) · [TONScan ↗](https://tonscan.org/address/0:4ce8ab2ce6607b84faa3bf7e3e98e994011d923f3c1d5b22a79b33c011597b45) |
| **UsdRate** | `0:530d2b763acf8195df060028f76c98fcb254d01c1c86b4636384c06b2071ebaf` | [Tonviewer ↗](https://tonviewer.com/0:530d2b763acf8195df060028f76c98fcb254d01c1c86b4636384c06b2071ebaf) · [TONScan ↗](https://tonscan.org/address/0:530d2b763acf8195df060028f76c98fcb254d01c1c86b4636384c06b2071ebaf) |

<details>
<summary>Contract TVM code hashes & verification details (<code>dodged-open-1</code>)</summary>

| Contract | TVM `codeHash` (SHA-256) |
| --- | --- |
| `StoreRoot` | `b73d2614e085f97b3e5058d6ba8c0b98df8089356b92127ee100a933cd22cbb2` |
| `Treasury` | `d417677f7c4e44b6cda7851e43f9c1db91f60deef41b52c7b79829c7c28f24c2` |
| `Board` | `82561f57ad6606f3e0b49d5b900154a246ac4dcec66a81673287e5df4517764e` |
| `UsdRate` | `40c5f3770c42a33ece6e2336d20635fb1048df7b38a179ae07009e7e09b96cbd` |
| `GameSale` *(per-game)* | `16c8265d2a9afc3e3415be18fff1ae72d968ed94498e53ee74ca56a9132f61b0` |
| `Receipt` *(per-purchase)* | `e1ffc7dfe79d631beba0e160f2e27025cabca777525f3e79fa617f4784916355` |
| `VipPass` *(30-day escrow)* | `76a6d804e299d48b9b9085a184d800d1518bd33e600f7fbc9015463a880072dd` |

- **Family `codesHash`:** `a778109db5cb7e05ef3f2a3d1fe9d63feb8b58185dbcb1c19069f8de7b691087`
- **Tolk `sources.hash`:** `21ae57acf4659f41f930b0940a50df600efe8b047f4fe42544148ff87b8ad53d`
- **Canonical Launcher Record (`ownRecord`):** `03bf65295505b69e87e39bb033cb68fb61ac4e4139dbf0894abc5dc4be71c3e4`

</details>

## Build from Source

Requires Windows 10/11 x64 and Python 3.11+ (pinned build tools are fetched and verified automatically):

```powershell
python -I tools/launcher_toolchain.py
python -I tools/build_launcher.py --fetch
python -I tools/build_launcher.py --offline --jobs 8
```

Outputs `launcher/target/release-files/dodged.exe` (build in a folder with no `.cargo/config.toml` above it). To verify any release binary against clean sources:

```powershell
python -I tools/rebuild_launcher.py <clean-source-dir> <release-dir-or-exe>
```

## Inside the Repo

| Folder | What's inside |
| --- | --- |
| [`launcher/`](launcher/) | Windows desktop client and headless server seeder |
| [`tools/`](tools/) | Reproducible build and verification scripts |
| [`site/`](site/) | Project landing page ([getdodged.com](https://getdodged.com/)) |
| [`games/`](games/) | Standalone game asset preparers |
| [`docs/`](docs/) & [`spec/`](spec/) | Documentation and protocol specifications |

## License

Code is dual-licensed under [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT); protocol specifications in [`spec/`](spec/LICENSE) are public domain (`CC0-1.0`). Provided "AS IS" — non-custodial software with no operator access to user funds, keys, or files.
