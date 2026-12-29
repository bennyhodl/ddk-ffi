/**
 * The pieces of a contract on their own, for a caller that builds the rest
 * itself: its transactions, and the adaptor signatures over its CETs. Run with
 * `pnpm dev`. For a whole contract, see contract.ts.
 */
import {
  PrivateKeySigner,
  buildDlcTransactions,
  decryptAdaptorSignature,
  signCetAdaptors,
  verifyCetAdaptors,
  version,
  type CetAdaptors,
  type PartyParams,
} from '@bennyblader/ddk'

// Fixture keys, DEMO ONLY.
const secretKey = (marker: number) => Buffer.alloc(32, marker)
const publicKey = (marker: number) => PrivateKeySigner.fromSecretKey(secretKey(marker)).publicKey()
const p2wpkh = (marker: number) => Buffer.concat([Buffer.from('0014', 'hex'), Buffer.alloc(20, marker)])

const party = (marker: number, serialId: bigint): PartyParams => ({
  fundPubkey: publicKey(marker),
  changeScriptPubkey: p2wpkh(marker),
  changeSerialId: serialId,
  payoutScriptPubkey: p2wpkh(marker),
  payoutSerialId: serialId,
  inputs: [{ txid: '11'.repeat(32), vout: marker, maxWitnessLen: 108, serialId }],
  dlcInputs: [],
  inputAmount: 200_000n,
  collateral: 100_000n,
})

console.log(`ddk ${version()}\n`)

// 1) The transactions, as bitcoinjs-lib objects.
const transactions = buildDlcTransactions({
  offer: party(1, 10n),
  accept: party(2, 20n),
  payouts: [
    { offer: 200_000n, accept: 0n },
    { offer: 0n, accept: 200_000n },
  ],
  feeRatePerVb: 2n,
  fundLocktime: 0,
  cetLocktime: 0,
  refundLocktime: 100,
  fundOutputSerialId: 5n,
  contractFlags: 0,
})
console.log(`fund    ${transactions.fund.getId()}:${transactions.fundVout} (${transactions.fundValue} sats)`)
transactions.cets.forEach((cet, i) => console.log(`cet ${i}   ${cet.getId()}`))
console.log(`refund  ${transactions.refund.getId()}\n`)

// 2) An adaptor signature per CET, each encrypted to the point of one outcome.
//    A real point comes from an offer's oracle announcement: cetAdaptorPoints.
const outcomeSecret = 7
const adaptors: CetAdaptors = {
  cets: transactions.cets,
  points: [
    { cetIndex: 0, point: publicKey(outcomeSecret) },
    { cetIndex: 1, point: publicKey(8) },
  ],
  fundingWitnessScript: transactions.fundingWitnessScript,
  fundValue: transactions.fundValue,
}
const signatures = signCetAdaptors(adaptors, secretKey(1))
verifyCetAdaptors(adaptors, publicKey(1), signatures)
console.log(`signed and verified ${signatures.length} adaptor signatures`)

// 3) The oracle's signature of an outcome is R‖s, and s unlocks its CET.
const oracleSignature = Buffer.concat([publicKey(3).slice(1), secretKey(outcomeSecret)])
const signature = decryptAdaptorSignature(signatures[0]!, [oracleSignature])
console.log(`decrypted the signature of cet 0: ${Buffer.from(signature).toString('hex').slice(0, 32)}…`)
