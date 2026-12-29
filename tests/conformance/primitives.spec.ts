import { describe, test, expect } from 'vitest'
import * as ddk from '@bennyblader/ddk'
import { Transaction } from 'bitcoinjs-lib'

const buf = (hex: string) => Buffer.from(hex, 'hex')

// Three CETs spending one funding output, and the key that signs them.
const CETS = [
  '020000000147b43b537349916c25a09147abaca2a1de990d9000ea0000d5abaa97a61babae0100000000feffffff0140420f00000000001600144dea10fda9abc99d6bbaf987a67496757a99037a8c106460',
  '020000000147b43b537349916c25a09147abaca2a1de990d9000ea0000d5abaa97a61babae0100000000feffffff0140420f000000000016001444d2c81bcca76f60a986b513f89eb1207d5a03ab8c106460',
  '020000000147b43b537349916c25a09147abaca2a1de990d9000ea0000d5abaa97a61babae0100000000feffffff0220a10700000000001600144dea10fda9abc99d6bbaf987a67496757a99037a20a107000000000016001444d2c81bcca76f60a986b513f89eb1207d5a03ab8c106460',
].map((hex) => Transaction.fromHex(hex))
const SECRET_KEY = buf('9ded9e23cc19cf61e004c3c14f055364cad1fcc54853028f650be6003768d9e7')

const publicKeyOf = (secretKey: Uint8Array) => ddk.PrivateKeySigner.fromSecretKey(secretKey).publicKey()

const adaptors: ddk.CetAdaptors = {
  cets: CETS,
  points: CETS.map((_, cetIndex) => ({
    cetIndex,
    point: publicKeyOf(Buffer.alloc(32, cetIndex + 1)),
  })),
  fundingWitnessScript: buf('0014cb70b173121645ded90813c58aeff95127f541c8'),
  fundValue: 1_001_700n,
}

describe('adaptor signatures', () => {
  const signatures = ddk.signCetAdaptors(adaptors, SECRET_KEY)

  test('one 162-byte signature per point, valid for its CET', () => {
    expect(signatures.map((signature) => signature.length)).toEqual([162, 162, 162])
    ddk.verifyCetAdaptors(adaptors, publicKeyOf(SECRET_KEY), signatures)
  })

  test('verification fails unless every signature is there and in place', () => {
    const publicKey = publicKeyOf(SECRET_KEY)
    for (const set of [[], signatures.slice(0, 2), [...signatures, signatures[0]!], signatures.toReversed()]) {
      expect(() => ddk.verifyCetAdaptors(adaptors, publicKey, set)).toThrow()
    }
    expect(() => ddk.verifyCetAdaptors(adaptors, publicKeyOf(Buffer.alloc(32, 9)), signatures)).toThrow()
  })

  // An oracle signature is R‖s, and s is the secret of the point it unlocks.
  test('an oracle signature decrypts the signature encrypted to its point', () => {
    const oracleSignature = Buffer.concat([publicKeyOf(Buffer.alloc(32, 5)).slice(1), Buffer.alloc(32, 1)])
    const decrypted = ddk.decryptAdaptorSignature(signatures[0]!, [oracleSignature])
    expect(decrypted.length).toBe(64)
    expect(() => ddk.decryptAdaptorSignature(signatures[0]!, [])).toThrow()
  })
})

describe('transactions', () => {
  const party = (marker: number, serial: bigint): ddk.PartyParams => ({
    fundPubkey: publicKeyOf(Buffer.alloc(32, marker)),
    changeScriptPubkey: Buffer.concat([buf('0014'), Buffer.alloc(20, marker)]),
    changeSerialId: serial,
    payoutScriptPubkey: Buffer.concat([buf('0014'), Buffer.alloc(20, marker + 1)]),
    payoutSerialId: serial + 1n,
    inputs: [
      {
        txid: CETS[0]!.getId(),
        vout: marker,
        maxWitnessLen: 108,
        serialId: serial,
      },
    ],
    dlcInputs: [],
    inputAmount: 150_000_000n,
    collateral: 100_000_000n,
  })
  const params: ddk.BuildDlcTransactionsParams = {
    offer: party(1, 10n),
    accept: party(3, 20n),
    payouts: [
      { offer: 200_000_000n, accept: 0n },
      { offer: 50_000_000n, accept: 150_000_000n },
    ],
    feeRatePerVb: 4n,
    fundLocktime: 0,
    cetLocktime: 10,
    refundLocktime: 100,
    fundOutputSerialId: 5n,
    contractFlags: 0,
  }

  test('builds the funding transaction, the CETs and the refund', () => {
    const txs = ddk.buildDlcTransactions(params)
    expect(txs.fund).toBeInstanceOf(Transaction)
    expect(txs.fund.getId()).toBe(txs.fundTxid)
    expect(txs.fund.outs[txs.fundVout]!.value).toBe(txs.fundValue)
    expect(txs.cets.map((cet) => [cet.locktime, cet.outs.length])).toEqual([
      [10, 1],
      [10, 2],
    ])
    expect(txs.refund.locktime).toBe(100)
    for (const tx of [...txs.cets, txs.refund]) {
      expect(Buffer.from(tx.ins[0]!.hash).reverse().toString('hex')).toBe(txs.fundTxid)
      expect(tx.ins[0]!.index).toBe(txs.fundVout)
    }
  })

  test('refuses inputs from a party without collateral', () => {
    const accept = { ...params.accept, collateral: 0n }
    expect(() => ddk.buildDlcTransactions({ ...params, accept })).toThrow()
  })
})
