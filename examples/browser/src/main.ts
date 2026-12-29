import {
  init,
  version,
  convertMnemonicToSeed,
  createExtkeyFromSeed,
  getPubkeyFromExtkey,
  buildDlcTransactions,
  type PartyParams,
} from '@bennyblader/ddk'

const hex = (b: Uint8Array) => Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('')
const out = document.getElementById('result')!

try {
  await init()
  const seed = convertMnemonicToSeed(
    'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about',
    undefined,
  )
  const pubkey = getPubkeyFromExtkey(createExtkeyFromSeed(seed, 'regtest'), 'regtest')
  const party = (serialId: bigint): PartyParams => ({
    fundPubkey: pubkey,
    changeScriptPubkey: new Uint8Array([0, 20, ...new Uint8Array(20)]),
    changeSerialId: serialId,
    payoutScriptPubkey: new Uint8Array([0, 20, ...new Uint8Array(20)]),
    payoutSerialId: serialId,
    inputs: [{ txid: '11'.repeat(32), vout: 0, maxWitnessLen: 108, serialId }],
    dlcInputs: [],
    inputAmount: 200_000n,
    collateral: 100_000n,
  })
  const { fund, fundTxid, fundingWitnessScript } = buildDlcTransactions({
    offer: party(1n),
    accept: party(2n),
    payouts: [{ offer: 200_000n, accept: 0n }],
    feeRatePerVb: 1n,
    fundLocktime: 0,
    cetLocktime: 0,
    refundLocktime: 100,
    fundOutputSerialId: 3n,
    contractFlags: 0,
  })
  // `fund` is a bitcoinjs-lib Transaction, so this also checks that the bundle
  // carries one that works in a page.
  if (fund.getId() !== fundTxid) throw new Error('bitcoinjs-lib computed another txid')
  out.textContent = JSON.stringify({
    ok: true,
    version: version(),
    fundingScript: hex(fundingWitnessScript),
    crossOriginIsolated: self.crossOriginIsolated,
  })
} catch (e) {
  out.textContent = JSON.stringify({ ok: false, error: String(e) })
}
