# DLC Dev Kit FFI Bindings

**Rust-powered DLC (Discreet Log Contracts) bindings for JavaScript environments**

This repository provides high-performance Rust bindings for [dlcdevkit](https://github.com/bennyhodl/dlcdevkit) and [rust-dlc](https://github.com/p2pderivatives/rust-dlc), making DLC functionality available in:

- **Node.js and browsers**: [@bennyblader/ddk](./packages/node-browser) - generated N-API native bindings for Node, WebAssembly for browsers
- **React Native**: [@bennyblader/ddk-rn](./packages/react-native) - UniFFI-based native bindings with JSI

[![GitHub](https://img.shields.io/github/license/bennyhodl/ddk-ffi)](https://github.com/bennyhodl/ddk-ffi/blob/master/LICENSE)

## 📦 Packages

Neither package compiles anything on install — both ship prebuilt binaries.

### [@bennyblader/ddk](./packages/node-browser) - Node.js and browsers

One package, two bindings generated from the same `ddk-ffi` crate as the React
Native package. `exports` conditions pick one at resolve time: Node gets native
N-API bindings, browsers get WebAssembly.

```bash
npm install @bennyblader/ddk bitcoinjs-lib
```

```typescript
import { init, version } from '@bennyblader/ddk'

await init() // loads the wasm in a browser; a no-op on Node
version()
```

**Features:**

- Generated from `ddk-ffi`, so the API matches `ddk-rn` by construction
- Node: prebuilt binaries for macOS ARM64 and Linux x64 through
  `@bennyblader/ddk-<platform>` optional dependencies — nothing compiles on install,
  and it throws on a platform without one rather than silently using wasm
- Browsers: `ddk_ffi.wasm` (4.8MB, 2.9MB gzipped), no COOP/COEP headers needed;
  also available anywhere as `@bennyblader/ddk/wasm`
- Full TypeScript support, the same API as Node after `await init()`
- ESM-only

It replaces `@bennyblader/ddk-ts`.

[View package documentation →](./packages/node-browser/README.md)

### [@bennyblader/ddk-rn](./packages/react-native) - React Native

React Native bindings using UniFFI for mobile DLC applications.

```bash
npm install @bennyblader/ddk-rn bitcoinjs-lib
```

**Features:**

- JSI-based high-performance bridge
- iOS and Android support, shipped as a prebuilt XCFramework + JNI libraries
- Requires React Native 0.88 or later; built and E2E-tested against 0.89
- TurboModule optimizations

[View package documentation →](./packages/react-native/README.md)

> Prereleases publish to the `next` dist-tag: `npm install @bennyblader/ddk-rn@next`.

## 🎯 The contract API

The whole DLC lifecycle — offer, accept, fund, sign, settle, and splice — with
no contract store. Every transaction is rebuilt from the offer, accept and sign
messages when it is needed, so the messages are all you have to keep.

### Types

Both packages expose the same functions and the same types.

| In the API | In JavaScript |
|---|---|
| `Psbt`, `Transaction` | [bitcoinjs-lib](https://github.com/bitcoinjs/bitcoinjs-lib)'s own classes |
| amounts | `bigint`, in satoshis |
| txids | hex string, as `Transaction.getId()` returns |
| messages, scripts, keys, signatures | `Uint8Array` |

`bitcoinjs-lib` is a peer dependency (6.1.7 or later, or 7), so a `Psbt` this
library returns is an instance of the class your app imports. Version 7 is the
better fit: its amounts are `bigint` and its scripts `Uint8Array`, as here. With
version 6, wrap a script this library returns in a `Buffer` and convert
bitcoinjs-lib's `number` amounts.

Messages are the lightning TLV encoding: the same bytes node-dlc produces. In
Node a `Buffer` is a `Uint8Array`, so it can be passed anywhere bytes are taken.

### Lifecycle

```
      offerer                                             acceptor
         │                                                   │
  createOffer ────────────────  offer  ──────────────▶ acceptOffer
         │                                                   │
  signAccept  ◀───────────────  accept ──────────────────────┘
         │
         └────────────────────   sign  ──────────────▶ finalizeSign
                                                             │
                                               signed funding transaction
                                                             │
                              ┌──────────────────────────────┴───────┐
                          settleCet                            settleRefund
                 (the oracles attested → pays            (the locktime passed →
                  the attested outcome)                   returns each collateral)
```

Each step verifies the message it is given before it signs anything.

```typescript
import {
  ContractKeyProvider,
  Signers,
  acceptOffer,
  chainHashFromNetwork,
  createOffer,
  finalizeSign,
  fundingInput,
  offerTemporaryContractId,
  settleCet,
  settleRefund,
  signAccept,
} from '@bennyblader/ddk'; // or '@bennyblader/ddk-rn'
import { Transaction } from 'bitcoinjs-lib';

// What each party signs with, built once per wallet: its contract keys, and
// the wallet that signs its coins. A party that funds nothing needs no wallet.
const offererKeys = ContractKeyProvider.fromMnemonic(OFFERER_MNEMONIC, undefined, 'regtest');
const acceptorKeys = ContractKeyProvider.fromMnemonic(ACCEPTOR_MNEMONIC, undefined, 'regtest');
const offererSigners = new Signers(offererKeys).withWallet({
  signFundingPsbt: async (psbt) => psbt.signAllInputs(coinKey),
});
const acceptorSigners = new Signers(acceptorKeys);

// 1. Offer
const temporaryContractId = crypto.getRandomValues(new Uint8Array(32));
const offer = createOffer({
  chainHash: chainHashFromNetwork('regtest'),
  temporaryContractId,
  contractInfo: CONTRACT_INFO,
  offerCollateralSats: 100_000n,
  party: {
    fundingPubkey: offererKeys.fundingPubkey(temporaryContractId),
    fundingInputs: [fundingInput({ previousTransaction: Transaction.fromHex(COIN_TX), vout: 0 })],
    payoutSpk: OFFERER_SCRIPT,
    changeSpk: OFFERER_SCRIPT,
  },
  feeRatePerVb: 2n,
  cetLocktime: 0,
  refundLocktime: 1_900_000_000,
  contractFlags: 0,
});

// 2. Accept. Both parties derive their key from the offer's temporary id.
const { accept, contractId, transactions } = acceptOffer(
  offer,
  {
    party: {
      fundingPubkey: acceptorKeys.fundingPubkey(offerTemporaryContractId(offer)),
      fundingInputs: [],
      payoutSpk: ACCEPTOR_SCRIPT,
      changeSpk: ACCEPTOR_SCRIPT,
    },
    minTimeoutInterval: 0,
    maxTimeoutInterval: 4_294_967_295,
    nowUnix: BigInt(Math.floor(Date.now() / 1000)),
  },
  acceptorSigners
);

// 3. Sign, then 4. finalize
const { sign } = await signAccept(offer, accept, offererSigners);
const fundingTx = await finalizeSign(offer, accept, sign, acceptorSigners);
broadcast(fundingTx.toHex());

// 5. Settle: a CET once the oracles attest, or the refund once its locktime passes
const cet = settleCet(offer, accept, sign, [{ oracleIndex: 0, attestation: ATTESTATION }]);
const refund = settleRefund(offer, accept, sign);
```

Settling needs no key. Both halves of the 2-of-2 are already in the messages:
the refund signatures in the clear, and the CET signatures as adaptor signatures
that the attestation decrypts. Either party builds the same transaction.

`transactions` holds the unsigned `fund`, `cets` and `refund`, and names the
output they spend: `fundTxid`, `fundVout` and `fundValue`.

Runnable versions: `examples/node/src/contract.ts` (`pnpm contract`) and, on
device, `examples/react-native/src/App.tsx`.

### Signers

```typescript
class Signers {
  constructor(contractKeys: ContractSignerProvider);
  withWallet(wallet: FundingWallet): Signers;
}
interface FundingWallet {
  // Sign the inputs you own and return the PSBT; leave the rest.
  signFundingPsbt(psbt: Psbt): Promise<Psbt>;
}
```

`Signers` holds nothing about any contract: every key and coin is found from the
messages. The library hands the funding PSBT to the wallet at the step that
needs it and verifies what comes back. `signInput` is enough; finalizing is
optional.

A wallet that is not bitcoinjs-lib converts through base64, as bdk does:

```typescript
signFundingPsbt: async (psbt) => {
  const bdkPsbt = new BdkPsbt(psbt.toBase64());
  bdkWallet.sign(bdkPsbt);
  return Psbt.fromBase64(bdkPsbt.serialize());
};
```

A coin must be P2WPKH, P2SH-P2WPKH or a Taproot key-path spend. Those are the
witnesses that can be verified, and one that cannot is refused.

The built-in `DescriptorWallet` signs from a private `wpkh()` or `sh(wpkh())`
descriptor. It is for tests and scripts that have a descriptor and no wallet.

#### Contract keys

`ContractKeyProvider` derives a key per contract from a mnemonic, seed, xprv or
descriptor. It stores nothing, so one built from the same seed can sign in any
process. Secret keys stay in Rust.

To resolve keys yourself, implement `ContractSignerProvider`. Every field of the
request is read from the messages, and DDK-derived keys can be delegated back:

```typescript
const contractKeys: ContractSignerProvider = {
  getSigner(key) {
    const stored = contracts.findById(key.contractId);
    return stored?.legacyKey
      ? PrivateKeySigner.fromSecretKey(stored.legacyKey)
      : keys.getSigner(key);
  },
};
```

These callbacks are synchronous. A signer that needs the network or a person's
approval uses the calls below.

### Keys held somewhere else

For a vault, a hardware wallet or another device, each step that signs is split
in two: a request that says exactly what to sign, and a completion that verifies
the signatures and builds the message.

```typescript
// Acceptor
validateOffer(offer, minTimeoutInterval, maxTimeoutInterval, nowUnix);
const accepting = acceptRequest(offer, party);
const { accept } = completeAccept(
  offer,
  accepting.party, // `party` with its serial ids drawn: store this one
  await vault.sign(accepting.contract),
  accepting.funding.psbt
);

// Offerer
const signing = signRequest(offer, accept);
const { sign } = completeSign(
  offer,
  accept,
  await vault.sign(signing.contract),
  await wallet.sign(signing.funding.psbt)
);

// Acceptor
const finalizing = finalizeRequest(offer, accept, sign);
const fundingTx = completeFinalize(offer, accept, sign, await wallet.sign(finalizing.psbt));
```

Nothing has to stay in memory between the halves. Completion makes the request
again from its arguments, so approval can take a day, or finish on another
device.

A `contract` request holds the `refund` and `cets` as PSBTs, and the
`adaptorPoints` to encrypt each CET signature to, as `{ cetIndex, point }`. The
answer is a 64-byte compact refund signature and one 162-byte adaptor signature
per point. With the key in hand, `signContract(request, secretKey)` makes both.

A `funding` request lists the `walletInputs` and `spliceInputs` this party signs.
Both come back on the PSBT: `psbt.signInput(inputIndex, key)` either way. The
accept request already carries the acceptor's, so a signer that works in one
batch can sign them there; pass the result's `fundingPsbt` to `completeFinalize`.

### Splicing

A splice is an ordinary offer with a previous contract among its funding inputs.
Add wallet inputs to put collateral in, or make the new contract smaller to take
it out.

```typescript
const splice = createDlcSpliceInput(prevOffer, prevAccept, prevSign, Party.Offer);
const offer = createOffer({ ...params, party: { ...party, fundingInputs: [splice, extraCoin] } });
```

`Party.Offer` is the side the new offerer was on in the previous contract. From
there it signs and settles like any other: the previous contract's keys are
found from the splice input. `splicedContractIds(offer)` says which contracts an
offer spends.

### Checking and reading messages

| Function | |
|---|---|
| `validateOffer(offer, minTimeout, maxTimeout, nowUnix)` | structure, fee rate, collateral, oracle timeouts, and that no oracle event has matured |
| `validateAccept(offer, accept)` | the acceptor's refund and adaptor signatures |
| `verifyContract(offer, accept, sign)` | every signature in all three messages; returns `{ contractId, transactions }` |
| `contractTransactions(offer, accept, sign?)` | the transactions, without checking signatures. Pass `sign` when there is one |
| `computeContractId(offer, accept)` | the contract's 32-byte id |
| `offerTemporaryContractId(offer)` | the offer's temporary id |
| `contractInfoPayouts(contractInfo)` | the payout table: a row per labeled outcome, or per range of a numeric contract |

An offer that redirects the acceptor's payout to a third party, through a
payout-override record, is refused with `Unsupported`.

### Just the pieces

For a caller that builds the rest itself. `examples/node/src/index.ts` runs these.

| Function | |
|---|---|
| `cetAdaptorPoints(offer)` | the point each adaptor signature is encrypted to, as `{ cetIndex, point }[]` |
| `signCetAdaptors({ cets, points, fundingWitnessScript, fundValue }, secretKey)` | one adaptor signature per point |
| `verifyCetAdaptors({ … }, publicKey, signatures)` | throws unless there is exactly one valid signature per point |
| `decryptAdaptorSignature(signature, oracleSignatures)` | the ECDSA signature an attestation unlocks |
| `buildDlcTransactions(params)` | the funding transaction, CETs and refund, from each party's coins and scripts. Splices when a party has `dlcInputs` |

Keys: `convertMnemonicToSeed`, `createExtkeyFromSeed`,
`createExtkeyFromParentPath`, `getPubkeyFromExtkey`, `getXpubFromXpriv`.

### Errors

Every function throws `ContractError`. Switch on `error.tag`; any detail is under
`error.inner`, and `String(error)` is the readable message.

```typescript
try {
  settleCet(offer, accept, sign, attestations);
} catch (error) {
  if (ContractError.NoMatchingOutcome.instanceOf(error)) return; // not our event
  console.error(String(error)); // "invalid attestation: …"
}
```

`error.message` holds only the variant's name; that is how the generator builds it.

## 🏗️ Architecture

Both packages follow a **pure wrapper approach** around dlcdevkit and rust-dlc:

```
┌─────────────────┐    ┌──────────────┐    ┌─────────────┐
│   JavaScript    │    │   Generated  │    │    Rust     │
│   Application   │───▶│   Bindings   │───▶│  ddk / dlc  │
│                 │    │  (TS + FFI)  │    │   (Core)    │
└─────────────────┘    └──────────────┘    └─────────────┘
```

`ffi/src/` is the single source of truth for the interface. It is annotated
with UniFFI **proc-macros** (`#[derive(uniffi::Record)]`, `#[uniffi::export]`,
…) — there is no `.udl` file — and **both** packages are generated from the
compiled library by `uniffi-bindgen-react-native`: the JSI/C++ bindings for React
Native, and the N-API and wasm bindings for Node and browsers. Neither contains hand-written binding
code, so the Rust source and the generated TypeScript, C++, Swift, and Kotlin
cannot drift — from the crate or from each other.

That leaves one thing worth checking rather than three:

1. CI regenerates `packages/node-browser/{node,browser}/generated` and fails if it differs from what is committed
2. `packages/react-native/src/__tests__/contractBindings.test.js` checks that the generated JSI
   surface is complete — every function, record, and constructor present in both
   the TypeScript and the native symbol layer
3. `tests/conformance/contract.spec.ts` drives the full lifecycle end to end,
   including a splice rollover and the failure modes — against N-API and wasm

## 🛠️ Development

### Prerequisites

- Rust (latest stable)
- Node.js 20+
- pnpm
- Just (`cargo install just`)
- Android: `cargo install cargo-ndk --locked` and NDK 28.2.13676358
- The binding generator is installed by `pnpm install` at the root lockfile version.

### Project Structure

```text
ffi/                         # Shared Rust interface and UniFFI configuration
packages/
  node-browser/              # @bennyblader/ddk
    node/                    # Native loader and generated N-API bindings
    browser/                 # WASM loader and generated browser bindings
    scripts/                 # Build and release this package
  react-native/              # @bennyblader/ddk-rn
    src/generated/           # Generated TypeScript and TurboModule spec
    ios/                     # iOS adapter and XCFramework
    android/                 # Android adapter and JNI libraries
    cpp/                     # Generated JSI bindings
    justfile                 # Native build and device-test recipes
examples/
  node/
  browser/
  react-native/
tests/
  conformance/               # Shared Node/WASM contract tests
  compatibility/             # BAL interoperability and mobile replay vectors
justfile                     # Repository command entrypoint
```

### Development commands

Run these from the repository root:

```sh
just install
just build node
just build browser
just generate-react-native
just check
just format
just test rust
just test node
just test browser
just test react-native
just compat-messages

just example node
just example node contract
just example browser

just build react-native ios
just build react-native android
just native example-ios      # Install CocoaPods for the mobile example
just example react-native ios
just example react-native android
just test react-native ios
just test react-native android
```

Node and browser remain one npm package. The package's export conditions select
the implementation; consumers keep importing `@bennyblader/ddk`.

See [DEVELOPMENT.md](./DEVELOPMENT.md) for prerequisites, native diagnostics and
the release process. Native builds must be rebuilt after changing Rust exports.

## 📄 License

MIT License - see [LICENSE](./LICENSE) file for details.

## 🤝 Contributing

Contributions welcome! Please ensure:

1. Checks and the relevant runtime tests pass (`just check`, `just test <runtime>`)
2. Bindings are regenerated when changing Rust code, and committed alongside it
3. API parity between the two packages is maintained
4. Documentation and the relevant `CHANGELOG.md` are updated

## 🔗 Links

- **GitHub**: https://github.com/bennyhodl/ddk-ffi
- **dlcdevkit**: https://github.com/bennyhodl/dlcdevkit
- **rust-dlc**: https://github.com/p2pderivatives/rust-dlc
- **UniFFI**: https://mozilla.github.io/uniffi-rs/
- **uniffi-bindgen-react-native**: https://jhugman.github.io/uniffi-bindgen-react-native/

---

Built with ❤️ using [dlcdevkit](https://github.com/bennyhodl/dlcdevkit)

### Turborepo builds and remote cache

Run `pnpm install --frozen-lockfile` at the repository root. One pnpm workspace
owns both packages, all examples, and the compatibility tests. Package scripts
still own their toolchains; Turbo schedules them and caches their outputs.

```sh
pnpm build:node          # Native Node library, generated TS, and local link
pnpm build:browser       # WASM and generated browser bindings
pnpm build:ios           # iOS XCFramework and React Native bindings
pnpm build:android       # Android JNI libraries and React Native bindings
pnpm build:app:ios       # Bindings, then a Release simulator app
pnpm build:app:android   # Bindings, then a Release APK
pnpm check
pnpm format
```

Use `pnpm turbo`, which fingerprints the installed Rust, Node, C compiler,
Xcode/SDK, Java, and NDK toolchains before calling Turbo. Native caches are
separate for different hosts and toolchains. Build inputs include the Rust
sources, Cargo lockfile, binding configuration, and the workspace lockfile.
Changes confined to the example do not invalidate the native binding task.
Checks and formatting always execute. Device tests continue to run against the
built apps, including apps restored from cache.

The first binding generation also compiles the workspace's pinned UniFFI CLI.
Cargo, Xcode, and Gradle retain their incremental caches for builds that miss
Turbo's artifact cache. Turbo stores the finished libraries/apps, not entire
compiler working directories.

#### Try a fresh build and a cache hit

```sh
pnpm clean:all
pnpm build:node           # May restore from Vercel if a matching build exists
pnpm build:node           # Look for "cache hit" and the Cached task count
pnpm clean               # Remove outputs but keep local/remote Turbo caches
pnpm build:node           # Restore the library without compiling it
just example node
```

For a guaranteed fresh compile even when Vercel has the artifacts:

```sh
pnpm clean:all
pnpm turbo run link:node --filter=@bennyblader/ddk --force
pnpm build:node
```

`pnpm clean` removes repository build outputs and compiler working directories.
`pnpm clean:all` also clears the local Turbo cache. Both preserve installed
packages, committed generated source, SDKs, and Vercel's shared cache.

#### Remote caching

```sh
pnpm exec turbo login
pnpm exec turbo link
```

Select the Vercel team that owns the cache. Each developer authenticates on their
own machine; the local association and credentials are not committed.
GitHub Actions uses the `TURBO_TEAM` repository variable and a Vercel OIDC
policy restricted to this repository and `.github/workflows/ci.yml`. The workflow
exchanges GitHub identity for a short-lived cache token. Fork PRs build without
remote-cache credentials.
