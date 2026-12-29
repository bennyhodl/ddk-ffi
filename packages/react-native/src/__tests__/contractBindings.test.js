/**
 * Binding-surface contract test for the generated stateless-contract API.
 *
 * The ddk-rn bindings run over JSI/Hermes and can't execute in a Node/Jest
 * environment (no native TurboModule), so runtime behavior is covered by the
 * shared Rust: `ddk-ffi` unit tests and the `ddk` (N-API) suite exercise the
 * exact same `ddk_ffi::contract` functions this binding wraps.
 *
 * What this test guards is that the bindings were GENERATED completely and
 * consistently across the whole JSI stack — every function/record/class is
 * present in the TypeScript surface AND has its native symbol in the FFI layer.
 * It catches the classic regression where ddk-ffi changed but ddk-rn wasn't
 * regenerated (e.g. a function silently missing from the generated bindings).
 */
const fs = require('fs');
const path = require('path');

const SRC = path.join(__dirname, '..', 'generated');
const read = (file) => fs.readFileSync(path.join(SRC, file), 'utf8');
const ddkFfi = read('ddk_ffi.ts'); // the TypeScript surface consumers import
const ffiLayer = read('ddk_ffi-ffi.ts'); // the native JSI symbol declarations
const index = read('index.tsx'); // the package entrypoint

const toSnake = (name) => name.replace(/[A-Z]/g, (c) => '_' + c.toLowerCase());

const FUNCTIONS = [
  'chainHashFromNetwork',
  'fundingInput',
  'createDlcSpliceInput',
  'createOffer',
  'acceptOffer',
  'signAccept',
  'finalizeSign',
  'acceptRequest',
  'completeAccept',
  'signRequest',
  'completeSign',
  'finalizeRequest',
  'completeFinalize',
  'signContract',
  'cetAdaptorPoints',
  'signCetAdaptors',
  'verifyCetAdaptors',
  'decryptAdaptorSignature',
  'buildDlcTransactions',
  'validateOffer',
  'validateAccept',
  'verifyContract',
  'settleCet',
  'settleRefund',
  'contractTransactions',
  'computeContractId',
  'offerTemporaryContractId',
  'contractInfoPayouts',
  'splicedContractIds',
];

const RECORD_TYPES = [
  'CreateOfferParams',
  'ContractPartyParams',
  'AcceptOfferParams',
  'FundingInputParams',
  'AcceptResult',
  'SignResult',
  'VerifiedContract',
  'DlcTransactions',
  'ContractKeyRequest',
  'AcceptRequest',
  'SignRequest',
  'ContractSigningRequest',
  'FundingSigningRequest',
  'WalletInput',
  'SpliceInput',
  'AdaptorPoint',
  'ContractSignatures',
  'CetAdaptors',
  'BuildDlcTransactionsParams',
  'PartyParams',
  'OracleAttestationRef',
  'PayoutRow',
  'ContractPayouts',
];

const CONSTRUCTORS = ['fromMnemonic', 'fromSeed', 'fromXprv', 'fromDescriptor'];

describe('generated ddk-rn bindings — stateless contract surface', () => {
  test.each(FUNCTIONS)('exposes function %s in the TS surface', (name) => {
    // signAccept and finalizeSign await the wallet, so they are async.
    expect(ddkFfi).toMatch(new RegExp(`export (async )?function ${name}\\(`));
  });

  test.each(FUNCTIONS)('function %s has a native JSI binding', (name) => {
    expect(ffiLayer).toContain(`ddk_ffi_fn_func_${toSnake(name)}`);
  });

  test.each(RECORD_TYPES)('exposes record type %s', (name) => {
    expect(ddkFfi).toContain(`export type ${name} = {`);
  });

  test('exposes the ContractKeyProvider class', () => {
    expect(ddkFfi).toContain('export class ContractKeyProvider');
    expect(ddkFfi).toMatch(/fundingPubkey\(temporaryContractId/);
    expect(ffiLayer).toContain(
      'ddk_ffi_fn_method_contractkeyprovider_funding_pubkey'
    );
  });

  test.each(CONSTRUCTORS)(
    'ContractKeyProvider.%s constructor is generated',
    (ctor) => {
      expect(ddkFfi).toContain(`static ${ctor}(`);
      expect(ffiLayer).toContain(
        `ddk_ffi_fn_constructor_contractkeyprovider_${toSnake(ctor)}`
      );
    }
  );

  test('exposes the Signers class with its wallet builder', () => {
    expect(ddkFfi).toContain('export class Signers');
    expect(ddkFfi).toMatch(/withWallet\(wallet/);
    expect(ffiLayer).toContain('ddk_ffi_fn_constructor_signers_new');
    expect(ffiLayer).toContain('ddk_ffi_fn_method_signers_with_wallet');
  });

  test('exposes the DescriptorWallet class and the FundingWallet callback', () => {
    expect(ddkFfi).toContain('export class DescriptorWallet');
    expect(ddkFfi).toContain('export interface FundingWallet');
    expect(ddkFfi).toMatch(/signFundingPsbt\(\s*psbt/);
    expect(ffiLayer).toContain(
      'ddk_ffi_fn_method_descriptorwallet_sign_funding_psbt'
    );
    expect(ffiLayer).toContain('ddk_ffi_fn_constructor_descriptorwallet_new');
  });

  // The one mapping that is configuration rather than code: without
  // [bindings.typescript.customTypes] in ffi/uniffi.toml these are strings.
  test('PSBTs and transactions are bitcoinjs-lib objects', () => {
    expect(ddkFfi).toContain("from 'bitcoinjs-lib'");
    expect(ddkFfi).toContain('export type Psbt = BitcoinPsbt');
    expect(ddkFfi).toContain('export type Transaction = BitcoinTransaction');
  });

  test('exposes the Party enum with both variants', () => {
    expect(ddkFfi).toContain('export enum Party {');
    expect(ddkFfi).toMatch(
      /enum Party \{[\s\S]*?Offer[\s\S]*?Accept[\s\S]*?\}/
    );
  });

  test('the package entrypoint re-exports the generated bindings', () => {
    expect(index).toContain("export * from './/ddk_ffi'");
  });
});
