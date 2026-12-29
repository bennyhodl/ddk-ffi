//! The contract lifecycle with this party's keys in reach: create, accept,
//! sign, finalize, and what can be read from or checked in the messages.
//!
//! Every function works from the wire messages alone and stores nothing. To
//! sign with keys held somewhere else, see [`crate::external`].

use crate::error::ContractError;
use crate::signer::Signers;
use crate::wire::{
    parse_network, to_array_32, AcceptMessage, ContractInfo, FundingInput, OfferMessage, Psbt,
    PublicKey, SignMessage, Transaction, Txid,
};
use bitcoin::{Amount, ScriptBuf};
use ddk::contract::{self as ddk_contract, advanced, external as ddk_external};
use ddk::ddk_manager::contract::{execution_contract_infos, ContractDescriptor};
use ddk_messages::OfferDlc;
use std::sync::Arc;

/// One side of a contract.
#[derive(Clone, Copy, uniffi::Enum)]
pub enum Party {
    /// The party that created the offer.
    Offer,
    /// The party that accepted the offer.
    Accept,
}

impl From<Party> for ddk_contract::Party {
    fn from(party: Party) -> Self {
        match party {
            Party::Offer => Self::Offer,
            Party::Accept => Self::Accept,
        }
    }
}

/// One party's side of a new contract.
#[derive(Clone, uniffi::Record)]
pub struct ContractPartyParams {
    /// The 33-byte compressed contract funding public key.
    pub funding_pubkey: PublicKey,
    /// The coins this party contributes, from `funding_input` or
    /// `create_dlc_splice_input`.
    pub funding_inputs: Vec<FundingInput>,
    /// The script CET and refund payouts are sent to.
    pub payout_spk: ScriptBuf,
    /// Orders the payout output; drawn at random when omitted.
    pub payout_serial_id: Option<u64>,
    /// The script funding change is sent to.
    pub change_spk: ScriptBuf,
    /// Orders the change output; drawn at random when omitted.
    pub change_serial_id: Option<u64>,
}

impl TryFrom<ContractPartyParams> for ddk_contract::PartyParams {
    type Error = ContractError;

    fn try_from(params: ContractPartyParams) -> Result<Self, ContractError> {
        Ok(Self {
            funding_pubkey: params.funding_pubkey.decode()?,
            funding_inputs: params
                .funding_inputs
                .iter()
                .map(FundingInput::decode)
                .collect::<Result<_, _>>()?,
            payout_spk: params.payout_spk,
            payout_serial_id: params.payout_serial_id,
            change_spk: params.change_spk,
            change_serial_id: params.change_serial_id,
        })
    }
}

/// Parameters for [`create_offer`].
#[derive(Clone, uniffi::Record)]
pub struct CreateOfferParams {
    /// The 32-byte chain hash the contract settles on.
    pub chain_hash: Vec<u8>,
    /// The 32-byte temporary contract id; drawn at random when omitted.
    pub temporary_contract_id: Option<Vec<u8>>,
    /// The contract's payouts and oracles.
    pub contract_info: ContractInfo,
    /// The collateral, in satoshis, contributed by the offering party.
    pub offer_collateral_sats: Amount,
    pub party: ContractPartyParams,
    /// Orders the funding output; drawn at random when omitted.
    pub fund_output_serial_id: Option<u64>,
    pub fee_rate_per_vb: u64,
    /// The earliest time CETs can be broadcast; not after the closest oracle
    /// event maturity. The offer's creation time lets a CET settle as soon as
    /// the oracles attest.
    pub cet_locktime: u32,
    /// The time after which the refund transaction can be broadcast.
    pub refund_locktime: u32,
    /// Contract feature flags. Use `0` unless a protocol extension requires otherwise.
    pub contract_flags: u8,
}

/// Parameters for [`accept_offer`].
#[derive(Clone, uniffi::Record)]
pub struct AcceptOfferParams {
    pub party: ContractPartyParams,
    /// The minimum accepted interval between oracle maturity and the refund locktime.
    pub min_timeout_interval: u32,
    /// The maximum accepted interval between oracle maturity and the refund locktime.
    pub max_timeout_interval: u32,
    /// The accepting party's clock, as a unix timestamp in seconds.
    ///
    /// An offer whose closest oracle event matured at or before this time is
    /// rejected, because the offering party may already know the outcome.
    pub now_unix: u64,
}

/// A contract's unsigned transactions.
#[derive(Clone, uniffi::Record)]
pub struct DlcTransactions {
    pub fund: Transaction,
    pub cets: Vec<Transaction>,
    pub refund: Transaction,
    /// The txid of `fund`. Signing does not change it.
    pub fund_txid: Txid,
    /// The index in `fund` of the 2-of-2 output every CET and the refund spend.
    pub fund_vout: u32,
    /// The amount in that output.
    pub fund_value: Amount,
    /// The 2-of-2 script that output pays to, as P2WSH.
    pub funding_witness_script: ScriptBuf,
}

impl From<ddk_dlc::DlcTransactions> for DlcTransactions {
    fn from(transactions: ddk_dlc::DlcTransactions) -> Self {
        let outpoint = transactions.get_fund_outpoint();
        Self {
            fund_txid: outpoint.txid.into(),
            fund_vout: outpoint.vout,
            fund_value: transactions.get_fund_output().value,
            fund: transactions.fund.into(),
            cets: transactions
                .cets
                .into_iter()
                .map(Transaction::from)
                .collect(),
            refund: transactions.refund.into(),
            funding_witness_script: transactions.funding_witness_script,
        }
    }
}

/// An accepted offer.
#[derive(Clone, uniffi::Record)]
pub struct AcceptResult {
    /// The message to send to the offering party.
    pub accept: AcceptMessage,
    /// The 32-byte id of the contract.
    pub contract_id: Vec<u8>,
    pub transactions: DlcTransactions,
    /// The funding PSBT, with whatever funding inputs the accepting party has
    /// already signed.
    pub funding_psbt: Psbt,
}

impl AcceptResult {
    pub(crate) fn new(offer: &OfferDlc, result: ddk_contract::AcceptResult) -> Self {
        Self {
            contract_id: contract_id(offer, &result.transactions),
            accept: result.accept.into(),
            transactions: result.transactions.into(),
            funding_psbt: result.funding_psbt.into(),
        }
    }
}

/// A signed accept.
#[derive(Clone, uniffi::Record)]
pub struct SignResult {
    /// The message to send to the accepting party.
    pub sign: SignMessage,
    /// The 32-byte id of the contract.
    pub contract_id: Vec<u8>,
    pub transactions: DlcTransactions,
}

impl SignResult {
    pub(crate) fn new(offer: &OfferDlc, result: ddk_contract::SignResult) -> Self {
        Self {
            contract_id: contract_id(offer, &result.transactions),
            sign: result.sign.into(),
            transactions: result.transactions.into(),
        }
    }
}

/// A contract whose three messages and every signature in them were verified.
#[derive(Clone, uniffi::Record)]
pub struct VerifiedContract {
    /// The 32-byte id of the contract.
    pub contract_id: Vec<u8>,
    pub transactions: DlcTransactions,
}

fn contract_id(offer: &OfferDlc, transactions: &ddk_dlc::DlcTransactions) -> Vec<u8> {
    advanced::contract_id_from_outpoint(
        transactions.get_fund_outpoint(),
        &offer.temporary_contract_id,
    )
    .to_vec()
}

// ---------------------------------------------------------------------------
// Building an offer
// ---------------------------------------------------------------------------

/// The 32-byte chain hash for a network (`bitcoin` / `testnet` / `signet` /
/// `regtest`). Use it for [`CreateOfferParams::chain_hash`].
#[uniffi::export]
pub fn chain_hash_from_network(network: String) -> Result<Vec<u8>, ContractError> {
    Ok(ddk_contract::chain_hash_from_network(parse_network(&network)?).to_vec())
}

/// A coin to fund a contract with. Only the first two fields are needed for a
/// P2WPKH coin.
#[derive(Clone, uniffi::Record)]
pub struct FundingInputParams {
    /// The transaction that created the coin.
    pub previous_transaction: Transaction,
    /// The coin's output index in that transaction.
    pub vout: u32,
    /// Orders the input in the funding transaction; drawn at random when
    /// omitted.
    pub input_serial_id: Option<u64>,
    /// `0xffffffff` when omitted.
    pub sequence: Option<u32>,
    /// The longest witness that will spend the coin, which the funding fee is
    /// computed from. That of a P2WPKH spend, 108, when omitted.
    pub max_witness_len: Option<u16>,
    /// The witness program of a P2SH-wrapped coin.
    pub redeem_script: Option<ScriptBuf>,
}

/// Builds a funding input from a wallet coin, for a party's `funding_inputs`.
#[uniffi::export]
pub fn funding_input(params: FundingInputParams) -> Result<FundingInput, ContractError> {
    Ok(ddk_contract::funding_input(
        &params.previous_transaction.decode()?,
        params.vout,
        params.input_serial_id,
        params.sequence.unwrap_or(u32::MAX),
        params
            .max_witness_len
            .unwrap_or(ddk_dlc::P2WPKH_WITNESS_SIZE as u16),
        params.redeem_script.unwrap_or_default(),
    )?
    .into())
}

/// Builds the funding input that spends a previous contract's 2-of-2 funding
/// output, from that contract's messages. An offer that carries one splices
/// that contract; only the offering party contributes splice inputs.
///
/// `local_party` is the side the new offering party was on in the previous
/// contract.
#[uniffi::export(default(input_serial_id = None))]
pub fn create_dlc_splice_input(
    prev_offer: OfferMessage,
    prev_accept: AcceptMessage,
    prev_sign: SignMessage,
    local_party: Party,
    input_serial_id: Option<u64>,
) -> Result<FundingInput, ContractError> {
    Ok(ddk_contract::create_dlc_splice_input(
        &prev_offer.decode()?,
        &prev_accept.decode()?,
        &prev_sign.decode()?,
        local_party.into(),
        input_serial_id,
        ddk_contract::DLC_INPUT_MAX_WITNESS_LEN,
    )?
    .into())
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

/// Creates the offer message to send to the accepting party.
#[uniffi::export]
pub fn create_offer(params: CreateOfferParams) -> Result<OfferMessage, ContractError> {
    let chain_hash = to_array_32(&params.chain_hash, "chain_hash")?;
    let temporary_contract_id = params
        .temporary_contract_id
        .map(|id| to_array_32(&id, "temporary_contract_id"))
        .transpose()?;
    Ok(ddk_contract::create_offer(ddk_contract::CreateOfferParams {
        chain_hash,
        temporary_contract_id,
        contract_info: params.contract_info.decode()?,
        offer_collateral: params.offer_collateral_sats,
        party: params.party.try_into()?,
        fund_output_serial_id: params.fund_output_serial_id,
        fee_rate_per_vb: params.fee_rate_per_vb,
        cet_locktime: Some(params.cet_locktime),
        refund_locktime: params.refund_locktime,
        contract_flags: params.contract_flags,
    })?
    .into())
}

/// Accept an offer. The accepting party's wallet signs nothing yet: its inputs
/// are signed in [`finalize_sign`], once the offering party has signed.
#[uniffi::export]
pub fn accept_offer(
    offer: OfferMessage,
    params: AcceptOfferParams,
    signers: Arc<Signers>,
) -> Result<AcceptResult, ContractError> {
    let offer = offer.decode()?;
    ddk_contract::validate_offer(
        &offer,
        params.min_timeout_interval,
        params.max_timeout_interval,
        params.now_unix,
    )?;
    let request = ddk_external::accept_request(&offer, params.party.try_into()?)?;
    let signatures = signers.sign_contract(&offer, request.contract())?;
    let unsigned_psbt = request.funding().psbt.clone();
    let result = ddk_external::complete_accept(request, signatures, &unsigned_psbt)?;
    Ok(AcceptResult::new(&offer, result))
}

/// Verify the accept and sign the contract: the contract key signs the refund,
/// the CETs and this party's half of each spliced input, and the wallet signs
/// this party's funding inputs. Every key is found from the messages.
#[uniffi::export]
pub async fn sign_accept(
    offer: OfferMessage,
    accept: AcceptMessage,
    signers: Arc<Signers>,
) -> Result<SignResult, ContractError> {
    let offer = offer.decode()?;
    let request = ddk_external::sign_request(&offer, &accept.decode()?)?;
    let signatures = signers.sign_contract(&offer, request.contract())?;
    let psbt = signers.sign_funding(&offer, request.funding()).await?;
    let result = ddk_external::complete_sign(request, signatures, &psbt)?;
    Ok(SignResult::new(&offer, result))
}

/// Verify the signed contract and complete the funding transaction, ready to
/// broadcast: the wallet signs the accepting party's funding inputs, and the
/// contract key its half of each spliced input.
#[uniffi::export]
pub async fn finalize_sign(
    offer: OfferMessage,
    accept: AcceptMessage,
    sign: SignMessage,
    signers: Arc<Signers>,
) -> Result<Transaction, ContractError> {
    let offer = offer.decode()?;
    let request = ddk_external::finalize_request(&offer, &accept.decode()?, &sign.decode()?)?;
    let psbt = signers.sign_funding(&offer, request.funding()).await?;
    Ok(ddk_external::complete_finalize(request, &psbt)?.into())
}

// ---------------------------------------------------------------------------
// Checking messages
// ---------------------------------------------------------------------------

/// Validates an offer's protocol version, funding inputs, fee rate, collateral,
/// and oracle timeouts. `now_unix` is the caller's clock as a unix timestamp in
/// seconds: an offer whose closest oracle event matured at or before it is
/// rejected, because the offering party may already know the outcome.
///
/// [`accept_offer`] runs this itself.
#[uniffi::export]
pub fn validate_offer(
    offer: OfferMessage,
    min_timeout_interval: u32,
    max_timeout_interval: u32,
    now_unix: u64,
) -> Result<(), ContractError> {
    Ok(ddk_contract::validate_offer(
        &offer.decode()?,
        min_timeout_interval,
        max_timeout_interval,
        now_unix,
    )?)
}

/// Validates an accept message against its offer: the accepting party's CET
/// adaptor signatures and refund signature must be valid for the contract the
/// two messages describe. [`sign_accept`] runs this itself.
#[uniffi::export]
pub fn validate_accept(offer: OfferMessage, accept: AcceptMessage) -> Result<(), ContractError> {
    let accept = accept.decode()?;
    Ok(advanced::verify_cet_adaptor_signatures(
        &offer.decode()?,
        &accept,
        ddk_contract::Party::Accept,
        &accept.refund_signature,
        &accept.cet_adaptor_signatures,
    )?)
}

/// Verifies that three messages describe one contract and that every signature
/// they carry is valid: both parties' refund and CET adaptor signatures, the
/// offering party's funding witnesses, and its half of each spliced input.
///
/// Use it on messages received or restored from storage. [`finalize_sign`] runs
/// it itself. The accepting party's funding witnesses are not in the messages,
/// so they are not covered.
#[uniffi::export]
pub fn verify_contract(
    offer: OfferMessage,
    accept: AcceptMessage,
    sign: SignMessage,
) -> Result<VerifiedContract, ContractError> {
    let verified =
        ddk_contract::verify_signed_contract(&offer.decode()?, &accept.decode()?, &sign.decode()?)?;
    Ok(VerifiedContract {
        contract_id: verified.contract_id().to_vec(),
        transactions: verified.into_transactions().into(),
    })
}

// ---------------------------------------------------------------------------
// Reading messages
// ---------------------------------------------------------------------------

/// The 32-byte temporary contract id an offer carries, which the accepting
/// party derives its key for the contract from.
#[uniffi::export]
pub fn offer_temporary_contract_id(offer: OfferMessage) -> Result<Vec<u8>, ContractError> {
    Ok(offer.decode()?.temporary_contract_id.to_vec())
}

/// The 32-byte contract id an offer and accept produce.
#[uniffi::export]
pub fn compute_contract_id(
    offer: OfferMessage,
    accept: AcceptMessage,
) -> Result<Vec<u8>, ContractError> {
    Ok(advanced::compute_contract_id(&offer.decode()?, &accept.decode()?)?.to_vec())
}

/// Rebuilds a contract's transactions without checking its signatures.
///
/// Pass `sign` for any contract that has one: a contract made before ddk
/// 2.0.0-rc.4 was priced under an older fee rule, and only the contract id in
/// its sign message says so.
#[uniffi::export(default(sign = None))]
pub fn contract_transactions(
    offer: OfferMessage,
    accept: AcceptMessage,
    sign: Option<SignMessage>,
) -> Result<DlcTransactions, ContractError> {
    let (offer, accept) = (offer.decode()?, accept.decode()?);
    let transactions = match sign {
        Some(sign) => {
            ddk_contract::create_signed_dlc_transactions(&offer, &accept, &sign.decode()?)?
        }
        None => ddk_contract::create_dlc_transactions(&offer, &accept)?,
    };
    Ok(transactions.into())
}

/// The ids of the previous contracts an offer splices, in funding-input order.
/// Empty for an offer that splices nothing.
#[uniffi::export]
pub fn spliced_contract_ids(offer: OfferMessage) -> Result<Vec<Vec<u8>>, ContractError> {
    Ok(offer
        .decode()?
        .funding_inputs
        .iter()
        .filter_map(|input| input.dlc_input.as_ref())
        .map(|dlc_input| dlc_input.contract_id.to_vec())
        .collect())
}

/// One row of a contract's payout table.
///
/// Enum-contract rows carry an `outcome` label; numeric-contract rows carry an
/// inclusive `[range_start, range_end]` of outcome values that share the payout.
#[derive(uniffi::Record)]
pub struct PayoutRow {
    /// The outcome label (enum contracts only).
    pub outcome: Option<String>,
    /// Inclusive start of the outcome range (numeric contracts only).
    pub range_start: Option<u64>,
    /// Inclusive end of the outcome range (numeric contracts only).
    pub range_end: Option<u64>,
    /// The payout to the offering party, in satoshis.
    pub offer_payout_sats: Amount,
    /// The payout to the accepting party, in satoshis.
    pub accept_payout_sats: Amount,
}

/// A contract's payouts, for display as a table.
#[derive(uniffi::Record)]
pub struct ContractPayouts {
    /// Total collateral (offer + accept), in satoshis.
    pub total_collateral_sats: Amount,
    /// `true` for enum contracts (rows are labeled outcomes); `false` for numeric
    /// contracts (rows are outcome ranges).
    pub is_enum: bool,
    /// The payout rows, in outcome order.
    pub rows: Vec<PayoutRow>,
}

/// Derives both parties' payouts for every outcome of a contract.
///
/// Handles both enum contracts (each row a labeled outcome) and numeric-outcome
/// contracts (each row an inclusive outcome range that shares a single payout,
/// as determined by the payout function and rounding intervals). Disjoint
/// contracts contribute the rows of each of their sub-contracts.
#[uniffi::export]
pub fn contract_info_payouts(
    contract_info: ContractInfo,
) -> Result<ContractPayouts, ContractError> {
    let contract_info = contract_info.decode()?;
    let total_collateral = contract_info.get_total_collateral();
    let mut is_enum = true;
    let mut rows = Vec::new();
    for info in &execution_contract_infos(&contract_info).map_err(payout_error)? {
        match &info.contract_descriptor {
            ContractDescriptor::Enum(descriptor) => {
                rows.extend(descriptor.outcome_payouts.iter().map(|row| PayoutRow {
                    outcome: Some(row.outcome.clone()),
                    range_start: None,
                    range_end: None,
                    offer_payout_sats: row.payout.offer,
                    accept_payout_sats: row.payout.accept,
                }));
            }
            ContractDescriptor::Numerical(descriptor) => {
                is_enum = false;
                let ranges = descriptor
                    .get_range_payouts(total_collateral)
                    .map_err(payout_error)?;
                rows.extend(ranges.into_iter().map(|range| PayoutRow {
                    outcome: None,
                    range_start: Some(range.start as u64),
                    range_end: Some(
                        range.start.saturating_add(range.count.saturating_sub(1)) as u64
                    ),
                    offer_payout_sats: range.payout.offer,
                    accept_payout_sats: range.payout.accept,
                }));
            }
        }
    }
    Ok(ContractPayouts {
        total_collateral_sats: total_collateral,
        is_enum,
        rows,
    })
}

fn payout_error(error: impl std::fmt::Display) -> ContractError {
    ContractError::Dlc {
        message: format!("failed to derive payouts: {error}"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::keys::ContractKeyProvider;
    use crate::settlement::OracleAttestationRef;
    use crate::signer::ContractSignerProvider;
    use crate::wire;
    use bitcoin::bip32::Xpriv;
    use bitcoin::Network;
    use ddk_contract::{
        AcceptOfferParams as RustAcceptOfferParams, CreateOfferParams as RustCreateOfferParams,
        PartyParams as RustPartyParams,
    };
    use ddk_messages::contract_msgs::ContractInfo;
    use ddk_messages::oracle_msgs::OracleAttestation;
    use ddk_messages::{AcceptDlc, FundingInput, SignDlc};
    use lightning::util::ser::Writeable;
    use std::str::FromStr;

    const MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    fn provider(network: &str) -> Arc<ContractKeyProvider> {
        ContractKeyProvider::from_mnemonic(MNEMONIC.to_string(), None, network.to_string()).unwrap()
    }

    #[test]
    fn funding_pubkey_is_deterministic() {
        let provider = provider("regtest");
        let temp_id = vec![7u8; 32];
        let pk1 = provider.funding_pubkey(temp_id.clone()).unwrap();
        let pk2 = provider.funding_pubkey(temp_id).unwrap();
        assert_eq!(pk1, pk2);
    }

    #[test]
    fn wrapper_matches_underlying_ddk_provider() {
        let wrapped = provider("regtest");
        let direct =
            ddk_contract::ContractKeyProvider::from_mnemonic(MNEMONIC, None, Network::Regtest)
                .unwrap();
        let temp_id = [42u8; 32];
        let expected = direct.funding_pubkey(temp_id).unwrap().into();
        assert_eq!(wrapped.funding_pubkey(temp_id.to_vec()).unwrap(), expected);
    }

    #[test]
    fn constructors_agree_across_mnemonic_seed_and_xprv() {
        let seed = bip39::Mnemonic::from_str(MNEMONIC).unwrap().to_seed("");
        let from_mnemonic = provider("bitcoin");
        let from_seed =
            ContractKeyProvider::from_seed(seed.to_vec(), "bitcoin".to_string()).unwrap();
        let xprv = Xpriv::new_master(Network::Bitcoin, &seed).unwrap();
        let from_xprv = ContractKeyProvider::from_xprv(xprv.encode().to_vec()).unwrap();

        let temp_id = vec![1u8; 32];
        let expected = from_mnemonic.funding_pubkey(temp_id.clone()).unwrap();
        assert_eq!(from_seed.funding_pubkey(temp_id.clone()).unwrap(), expected);
        assert_eq!(from_xprv.funding_pubkey(temp_id).unwrap(), expected);
    }

    #[test]
    fn rejects_wrong_length_temporary_id() {
        let provider = provider("regtest");
        let err = provider.funding_pubkey(vec![0u8; 31]).unwrap_err();
        assert!(matches!(
            err,
            ContractError::InvalidLength {
                expected: 32,
                actual: 31,
                ..
            }
        ));
    }

    #[test]
    fn rejects_unknown_network() {
        // ContractKeyProvider is intentionally not Debug (it holds secret key
        // material), so match on the Result rather than calling unwrap_err().
        let result = ContractKeyProvider::from_seed(vec![0u8; 64], "mainnet-typo".to_string());
        assert!(matches!(result, Err(ContractError::InvalidNetwork { .. })));
    }

    // -----------------------------------------------------------------------
    // Lifecycle marshalling round-trips.
    //
    // These build a contract via the direct `ddk::contract` API and via the FFI
    // records with identical data, then assert the wire-encoded messages match
    // byte-for-byte. All serial ids and the temporary id are fixed so
    // create_offer / accept_offer are deterministic.
    // -----------------------------------------------------------------------

    use bitcoin::absolute::LockTime;
    use bitcoin::bip32::DerivationPath;
    use bitcoin::transaction::Version;
    use bitcoin::{OutPoint, Sequence, Transaction, TxIn, TxOut, Witness};
    use ddk_messages::contract_msgs::{
        ContractDescriptor, ContractInfoInner, ContractOutcome, EnumeratedContractDescriptor,
        SingleContractInfo,
    };
    use ddk_messages::oracle_msgs::{
        tagged_announcement_msg, EnumEventDescriptor, EventDescriptor, OracleAnnouncement,
        OracleEvent, OracleInfo, SingleOracleInfo,
    };
    use secp256k1_zkp::{All, Keypair, Secp256k1, SecretKey, XOnlyPublicKey};

    const TOTAL_COLLATERAL: Amount = Amount::from_sat(100_000);
    const OFFER_TEMP_ID: [u8; 32] = [0x5c; 32];
    const NETWORK: Network = Network::Regtest;
    // The oracle behind the fixture announcement. Held as constants so
    // `attestation` can sign the outcomes the announcement commits to — the
    // nonce secret is what forces the signature's R to equal the announced
    // nonce, which is what `OracleAttestation::validate` checks.
    const ORACLE_SECRET: [u8; 32] = [88; 32];
    const ORACLE_NONCE_SECRET: [u8; 32] = [90; 32];
    const EVENT_ID: &str = "ddk-ffi-test";
    /// The fixture announcement's maturity. `validate_offer` rejects an offer
    /// whose `cet_locktime` is after the closest maturity date.
    const EVENT_MATURITY_EPOCH: u32 = 750;
    /// Far enough past the maturity to sit inside the 100..=100_000 timeout
    /// interval the tests accept offers with.
    const REFUND_LOCKTIME: u32 = 1_000;
    /// The acceptor's clock: before the event matures, so offers are accepted.
    const NOW_UNIX: u64 = 100;

    fn oracle_keypair(secp: &Secp256k1<All>) -> Keypair {
        Keypair::from_secret_key(secp, &SecretKey::from_slice(&ORACLE_SECRET).unwrap())
    }

    fn enum_contract_info() -> ContractInfo {
        enum_contract_info_with(TOTAL_COLLATERAL)
    }

    /// An attestation to one of the fixture contract's outcomes, as the oracle
    /// that signed its announcement would publish it.
    fn attestation(outcome: &str) -> OracleAttestation {
        let secp = Secp256k1::new();
        let oracle_key = oracle_keypair(&secp);
        let signature = ddk_dlc::secp_utils::schnorrsig_sign_with_nonce(
            &secp,
            &ddk_messages::oracle_msgs::tagged_attestation_msg(outcome),
            &oracle_key,
            &ORACLE_NONCE_SECRET,
        );
        OracleAttestation {
            event_id: EVENT_ID.to_string(),
            oracle_public_key: XOnlyPublicKey::from_keypair(&oracle_key).0,
            signatures: vec![signature],
            outcomes: vec![outcome.to_string()],
        }
    }

    pub(crate) fn attestation_ref(outcome: &str) -> OracleAttestationRef {
        OracleAttestationRef {
            oracle_index: 0,
            attestation: attestation(outcome).into(),
        }
    }

    // A two-outcome enum contract with `total` collateral ("up" pays it all to
    // the offerer, "down" all to the accepter).
    fn enum_contract_info_with(total: Amount) -> ContractInfo {
        let secp = Secp256k1::new();
        let oracle_key = oracle_keypair(&secp);
        let nonce_key =
            Keypair::from_secret_key(&secp, &SecretKey::from_slice(&ORACLE_NONCE_SECRET).unwrap());
        let oracle_event = OracleEvent {
            oracle_nonces: vec![XOnlyPublicKey::from_keypair(&nonce_key).0],
            event_maturity_epoch: EVENT_MATURITY_EPOCH,
            event_descriptor: EventDescriptor::EnumEvent(EnumEventDescriptor {
                outcomes: vec!["up".to_string(), "down".to_string()],
            }),
            event_id: EVENT_ID.to_string(),
        };
        let announcement = OracleAnnouncement {
            // No aux randomness: the announcement signature is the only
            // non-deterministic part of this fixture, and the ddk-rn example app
            // embeds the encoded contract info as a hex constant that
            // `print_example_fixtures` regenerates.
            announcement_signature: secp
                .sign_schnorr_no_aux_rand(&tagged_announcement_msg(&oracle_event), &oracle_key),
            oracle_public_key: XOnlyPublicKey::from_keypair(&oracle_key).0,
            oracle_event,
        };
        ContractInfo::SingleContractInfo(SingleContractInfo {
            total_collateral: total,
            contract_info: ContractInfoInner {
                contract_descriptor: ContractDescriptor::EnumeratedContractDescriptor(
                    EnumeratedContractDescriptor {
                        payouts: vec![
                            ContractOutcome {
                                outcome: "up".to_string(),
                                offer_payout: total,
                            },
                            ContractOutcome {
                                outcome: "down".to_string(),
                                offer_payout: Amount::ZERO,
                            },
                        ],
                    },
                ),
                oracle_info: OracleInfo::Single(SingleOracleInfo {
                    oracle_announcement: announcement,
                }),
            },
        })
    }

    const NUMERIC_DIGITS: u16 = 4;

    fn numeric_nonces(secp: &Secp256k1<All>) -> Vec<(Keypair, [u8; 32])> {
        (0..NUMERIC_DIGITS as u8)
            .map(|digit| {
                let secret = [91 + digit; 32];
                let key = SecretKey::from_slice(&secret).unwrap();
                (Keypair::from_secret_key(secp, &key), secret)
            })
            .collect()
    }

    /// A four-digit numeric contract paying the offerer 0 at 0, rising to the
    /// whole collateral at 15.
    pub(crate) fn numeric_contract_info() -> ContractInfo {
        use ddk_messages::contract_msgs::{
            NumericOutcomeContractDescriptor, PayoutCurvePiece, PayoutFunction,
            PayoutFunctionPiece, PayoutPoint, PolynomialPayoutCurvePiece, RoundingInterval,
            RoundingIntervals,
        };
        let secp = Secp256k1::new();
        let oracle_key = oracle_keypair(&secp);
        let point = |event_outcome, outcome_payout| PayoutPoint {
            event_outcome,
            outcome_payout,
            extra_precision: 0,
        };
        let oracle_event = OracleEvent {
            oracle_nonces: numeric_nonces(&secp)
                .iter()
                .map(|(key, _)| XOnlyPublicKey::from_keypair(key).0)
                .collect(),
            event_maturity_epoch: EVENT_MATURITY_EPOCH,
            event_descriptor: EventDescriptor::DigitDecompositionEvent(
                ddk_messages::oracle_msgs::DigitDecompositionEventDescriptor {
                    base: 2,
                    is_signed: false,
                    unit: "usd".to_string(),
                    precision: 0,
                    nb_digits: NUMERIC_DIGITS,
                },
            ),
            event_id: EVENT_ID.to_string(),
        };
        ContractInfo::SingleContractInfo(SingleContractInfo {
            total_collateral: TOTAL_COLLATERAL,
            contract_info: ContractInfoInner {
                contract_descriptor: ContractDescriptor::NumericOutcomeContractDescriptor(
                    NumericOutcomeContractDescriptor {
                        num_digits: NUMERIC_DIGITS,
                        payout_function: PayoutFunction {
                            payout_function_pieces: vec![PayoutFunctionPiece {
                                end_point: point(0, Amount::ZERO),
                                payout_curve_piece: PayoutCurvePiece::PolynomialPayoutCurvePiece(
                                    PolynomialPayoutCurvePiece {
                                        payout_points: vec![],
                                    },
                                ),
                            }],
                            last_endpoint: point(15, TOTAL_COLLATERAL),
                        },
                        rounding_intervals: RoundingIntervals {
                            intervals: vec![RoundingInterval {
                                begin_interval: 0,
                                rounding_mod: 1,
                            }],
                        },
                    },
                ),
                oracle_info: OracleInfo::Single(SingleOracleInfo {
                    oracle_announcement: OracleAnnouncement {
                        announcement_signature: secp.sign_schnorr_no_aux_rand(
                            &tagged_announcement_msg(&oracle_event),
                            &oracle_key,
                        ),
                        oracle_public_key: XOnlyPublicKey::from_keypair(&oracle_key).0,
                        oracle_event,
                    },
                }),
            },
        })
    }

    pub(crate) fn numeric_attestation_ref(value: u16) -> OracleAttestationRef {
        let secp = Secp256k1::new();
        let oracle_key = oracle_keypair(&secp);
        let outcomes: Vec<String> = (0..NUMERIC_DIGITS)
            .rev()
            .map(|bit| ((value >> bit) & 1).to_string())
            .collect();
        OracleAttestationRef {
            oracle_index: 0,
            attestation: wire::OracleAttestation::from(OracleAttestation {
                event_id: EVENT_ID.to_string(),
                oracle_public_key: XOnlyPublicKey::from_keypair(&oracle_key).0,
                signatures: outcomes
                    .iter()
                    .zip(numeric_nonces(&secp))
                    .map(|(digit, (_, nonce))| {
                        ddk_dlc::secp_utils::schnorrsig_sign_with_nonce(
                            &secp,
                            &ddk_messages::oracle_msgs::tagged_attestation_msg(digit),
                            &oracle_key,
                            &nonce,
                        )
                    })
                    .collect(),
                outcomes,
            }),
        }
    }

    fn p2wpkh_script(secp: &Secp256k1<All>, xpriv: &Xpriv, path: &DerivationPath) -> ScriptBuf {
        let public_key = xpriv
            .derive_priv(secp, path)
            .unwrap()
            .to_priv()
            .public_key(secp);
        ScriptBuf::new_p2wpkh(&public_key.wpubkey_hash().unwrap())
    }

    fn previous_transaction(value: Amount, script_pubkey: ScriptBuf) -> Transaction {
        Transaction {
            version: Version::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint::null(),
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value,
                script_pubkey,
            }],
        }
    }

    /// A P2WPKH coin described only by what `funding_input` requires.
    fn p2wpkh_coin(
        previous_transaction: Transaction,
        input_serial_id: u64,
    ) -> Result<wire::FundingInput, ContractError> {
        funding_input(FundingInputParams {
            previous_transaction: previous_transaction.into(),
            vout: 0,
            input_serial_id: Some(input_serial_id),
            sequence: None,
            max_witness_len: None,
            redeem_script: None,
        })
    }

    /// A party built exactly as the FFI provider-object model expects: the DLC
    /// funding key comes from a ContractKeyProvider (by temp id), and a single
    /// P2WPKH funding UTXO with a fixed serial id.
    struct BuiltParty {
        provider: Arc<ContractKeyProvider>,
        rust: RustPartyParams,
        script: ScriptBuf,
        funding_input: FundingInput,
    }

    fn build_party(seed_byte: u8, temp_id: [u8; 32], input_serial: u64) -> BuiltParty {
        let secp = Secp256k1::new();
        let xpriv = Xpriv::new_master(NETWORK, &[seed_byte; 64]).unwrap();
        let provider = ContractKeyProvider::from_xprv(xpriv.encode().to_vec()).unwrap();
        let funding_pubkey = provider
            .funding_pubkey(temp_id.to_vec())
            .unwrap()
            .decode()
            .unwrap();
        let path = DerivationPath::from_str("84h/1h/0h/0/0").unwrap();
        let script = p2wpkh_script(&secp, &xpriv, &path);
        let prev = previous_transaction(Amount::from_sat(200_000), script.clone());
        let funding_input = ddk_contract::funding_input(
            &prev,
            0,
            Some(input_serial),
            u32::MAX,
            108,
            ScriptBuf::new(),
        )
        .unwrap();
        let rust = RustPartyParams {
            funding_pubkey,
            funding_inputs: vec![funding_input.clone()],
            payout_spk: script.clone(),
            payout_serial_id: Some(input_serial + 1),
            change_spk: script.clone(),
            change_serial_id: Some(input_serial + 2),
        };
        BuiltParty {
            provider,
            rust,
            script,
            funding_input,
        }
    }

    fn ffi_party(party: &BuiltParty) -> ContractPartyParams {
        ContractPartyParams {
            funding_pubkey: party.rust.funding_pubkey.into(),
            funding_inputs: vec![party.funding_input.clone().into()],
            payout_spk: party.script.clone(),
            payout_serial_id: party.rust.payout_serial_id,
            change_spk: party.script.clone(),
            change_serial_id: party.rust.change_serial_id,
        }
    }

    #[test]
    fn create_offer_marshals_identically_to_ddk() {
        let offerer = build_party(11, OFFER_TEMP_ID, 100);
        let contract_info = enum_contract_info();
        let chain_hash = ddk_contract::chain_hash_from_network(NETWORK);

        let rust_params = RustCreateOfferParams {
            chain_hash,
            temporary_contract_id: Some(OFFER_TEMP_ID),
            contract_info: contract_info.clone(),
            offer_collateral: Amount::from_sat(60_000),
            party: offerer.rust.clone(),
            fund_output_serial_id: Some(500),
            fee_rate_per_vb: 2,
            cet_locktime: Some(EVENT_MATURITY_EPOCH),
            refund_locktime: REFUND_LOCKTIME,
            contract_flags: 0,
        };
        let direct = ddk_contract::create_offer(rust_params).unwrap();

        let ffi_params = CreateOfferParams {
            chain_hash: chain_hash.to_vec(),
            temporary_contract_id: Some(OFFER_TEMP_ID.to_vec()),
            contract_info: contract_info.clone().into(),
            offer_collateral_sats: Amount::from_sat(60_000),
            party: ffi_party(&offerer),
            fund_output_serial_id: Some(500),
            fee_rate_per_vb: 2,
            cet_locktime: EVENT_MATURITY_EPOCH,
            refund_locktime: REFUND_LOCKTIME,
            contract_flags: 0,
        };
        let ffi_offer = create_offer(ffi_params).unwrap();

        assert_eq!(ffi_offer, direct.into());
        // And the resulting offer passes validation.
        validate_offer(ffi_offer, 100, 100_000, NOW_UNIX).unwrap();
    }

    #[test]
    fn accept_offer_marshals_identically_to_ddk() {
        // Offerer builds and encodes an offer.
        let offerer = build_party(11, OFFER_TEMP_ID, 100);
        let contract_info = enum_contract_info();
        let chain_hash = ddk_contract::chain_hash_from_network(NETWORK);
        let offer = ddk_contract::create_offer(RustCreateOfferParams {
            chain_hash,
            temporary_contract_id: Some(OFFER_TEMP_ID),
            contract_info,
            offer_collateral: Amount::from_sat(60_000),
            party: offerer.rust,
            fund_output_serial_id: Some(500),
            fee_rate_per_vb: 2,
            cet_locktime: Some(EVENT_MATURITY_EPOCH),
            refund_locktime: REFUND_LOCKTIME,
            contract_flags: 0,
        })
        .unwrap();

        // The acceptor derives its DLC funding key from the offer's temp id.
        let acceptor = build_party(22, OFFER_TEMP_ID, 200);
        let funding_secret_key = acceptor
            .provider
            .inner
            .funding_secret_key(OFFER_TEMP_ID)
            .unwrap();

        let direct = ddk_contract::accept_offer(
            &offer,
            RustAcceptOfferParams {
                party: acceptor.rust.clone(),
                min_timeout_interval: 100,
                max_timeout_interval: 100_000,
                now_unix: NOW_UNIX,
            },
            &funding_secret_key,
        )
        .unwrap();

        let ffi = accept_offer(
            offer.into(),
            AcceptOfferParams {
                party: ffi_party(&acceptor),
                min_timeout_interval: 100,
                max_timeout_interval: 100_000,
                now_unix: NOW_UNIX,
            },
            signers(acceptor.provider.clone(), None),
        )
        .unwrap();

        // The funding PSBT carries no signatures yet, so it is deterministic
        // and must match byte-for-byte.
        assert_eq!(ffi.funding_psbt, direct.funding_psbt.into());

        // The full accept message is NOT byte-comparable: its CET adaptor
        // signatures use fresh nonces, so they differ between the two calls.
        // Instead verify its deterministic fields match the direct call.
        let decoded = ffi.accept.decode().unwrap();
        assert_eq!(
            decoded.temporary_contract_id,
            direct.accept.temporary_contract_id
        );
        assert_eq!(decoded.accept_collateral, direct.accept.accept_collateral);
        assert_eq!(decoded.funding_pubkey, direct.accept.funding_pubkey);
        assert_eq!(decoded.change_spk, direct.accept.change_spk);
        // The acceptor's funding key was derived inside Rust from the provider.
        assert_eq!(decoded.funding_pubkey, acceptor.rust.funding_pubkey);
    }

    // Exercises the full offer-building surface exactly as the example app does:
    // chain_hash_from_network + funding_input helpers, a ContractKeyProvider
    // funding key, and a valid oracle contract info, all the way through
    // create_offer + validate_offer.
    #[test]
    fn create_offer_via_ffi_helpers() {
        let secp = Secp256k1::new();
        let xpriv = Xpriv::new_master(NETWORK, &[9u8; 64]).unwrap();
        let path = DerivationPath::from_str("84h/1h/0h/0/0").unwrap();
        let script = p2wpkh_script(&secp, &xpriv, &path);
        let prev = previous_transaction(Amount::from_sat(200_000), script.clone());

        // Build the funding input and chain hash through the FFI helpers.
        let coin = p2wpkh_coin(prev, 100).unwrap();
        let chain_hash = chain_hash_from_network("testnet".to_string()).unwrap();
        assert_eq!(chain_hash.len(), 32);

        // Funding key from the provider; payout/change scripts from the wallet.
        let keys =
            ContractKeyProvider::from_mnemonic(MNEMONIC.to_string(), None, "testnet".to_string())
                .unwrap();
        let funding_pubkey = keys.funding_pubkey(vec![0x5c; 32]).unwrap();

        let params = CreateOfferParams {
            chain_hash,
            temporary_contract_id: Some(vec![0x5c; 32]),
            contract_info: enum_contract_info().into(),
            offer_collateral_sats: Amount::from_sat(60_000),
            party: ContractPartyParams {
                funding_pubkey,
                funding_inputs: vec![coin],
                payout_spk: script.clone(),
                payout_serial_id: Some(1),
                change_spk: script,
                change_serial_id: Some(2),
            },
            fund_output_serial_id: Some(3),
            fee_rate_per_vb: 2,
            cet_locktime: EVENT_MATURITY_EPOCH,
            refund_locktime: REFUND_LOCKTIME,
            contract_flags: 0,
        };

        let offer = create_offer(params).unwrap();
        validate_offer(offer, 100, 100_000, NOW_UNIX).unwrap();
    }

    // The complete funding flow with NO live oracle: a single-funded contract
    // (the offerer funds all collateral, the acceptor contributes nothing) is
    // driven offer -> accept -> fund PSBT -> descriptor-sign -> sign -> finalize
    // entirely through the FFI, producing a fully-signed funding transaction.
    // This is exactly the flow the example app runs.
    #[test]
    fn full_single_funded_flow_via_ffi() {
        let contract = single_funded_contract();

        // Standalone validation API: the same checks the lifecycle runs
        // internally, callable on stored/received messages at any time.
        validate_accept(contract.offer.clone(), contract.accept.clone()).unwrap();
        let verified = verify_contract(
            contract.offer.clone(),
            contract.accept.clone(),
            contract.sign.clone(),
        )
        .unwrap();
        let contract_id =
            compute_contract_id(contract.offer.clone(), contract.accept.clone()).unwrap();
        assert_eq!(verified.contract_id, contract_id);
        assert_eq!(
            contract.sign.decode().unwrap().contract_id.to_vec(),
            contract_id
        );
        let fund = verified.transactions;
        let unsigned = fund.fund.decode().unwrap();
        assert_eq!(fund.fund_txid, unsigned.compute_txid().into());
        let output = &unsigned.output[fund.fund_vout as usize];
        assert_eq!(output.value, fund.fund_value);
        assert_eq!(output.script_pubkey, fund.funding_witness_script.to_p2wsh());
        let signed_tx = finalize_sign(
            contract.offer,
            contract.accept,
            contract.sign,
            signers(contract.acceptor_keys, None),
        )
        .unwrap();

        assert_eq!(fund.fund_txid, signed_tx.compute_txid().into());
        assert_eq!(
            signed_tx.input.len(),
            1,
            "the offerer's single funding input"
        );
        assert!(
            !signed_tx.input[0].witness.is_empty(),
            "funding input is signed"
        );
    }

    /// The offer of a 100 000 sat two-outcome enum contract funded solely by the
    /// offerer, and the parameters the acceptor accepts it with. Each party's
    /// key provider and its own temporary contract id come with it, which is
    /// what signing and settlement need.
    pub(crate) struct SingleFundedOffer {
        pub offer: OfferMessage,
        pub accept_params: AcceptOfferParams,
        /// Signs the offerer's one wallet input (serial id 100, index 0).
        pub offerer_descriptor: String,
        pub offerer_keys: Arc<ContractKeyProvider>,
        pub offer_temp_id: Vec<u8>,
        pub acceptor_keys: Arc<ContractKeyProvider>,
    }

    pub(crate) fn single_funded_offer() -> SingleFundedOffer {
        single_funded_offer_of(enum_contract_info())
    }

    pub(crate) fn single_funded_offer_of(contract_info: ContractInfo) -> SingleFundedOffer {
        let secp = Secp256k1::new();
        let path = DerivationPath::from_str("84h/1h/0h/0/0").unwrap();

        // Offerer wallet: a wpkh descriptor and its index-0 P2WPKH funding UTXO.
        let offerer_master = Xpriv::new_master(NETWORK, &[3u8; 64]).unwrap();
        let offerer_script = p2wpkh_script(&secp, &offerer_master, &path);
        let offerer_descriptor = format!("wpkh({offerer_master}/84h/1h/0h/0/*)");
        let prev = previous_transaction(Amount::from_sat(200_000), offerer_script.clone());
        let funding = p2wpkh_coin(prev, 100).unwrap();

        // DLC funding keys (distinct from the wallet keys) from each party.
        let offerer_keys =
            ContractKeyProvider::from_xprv(offerer_master.encode().to_vec()).unwrap();
        let offer_temp_id = vec![0x5c; 32];
        let offerer_funding_pubkey = offerer_keys.funding_pubkey(offer_temp_id.clone()).unwrap();

        let acceptor_master = Xpriv::new_master(NETWORK, &[4u8; 64]).unwrap();
        let acceptor_keys =
            ContractKeyProvider::from_xprv(acceptor_master.encode().to_vec()).unwrap();
        let acceptor_funding_pubkey = acceptor_keys.funding_pubkey(offer_temp_id.clone()).unwrap();
        let acceptor_script = p2wpkh_script(&secp, &acceptor_master, &path);

        // Offer: single-funded, the offerer contributes all 100 000 sats.
        let offer = create_offer(CreateOfferParams {
            chain_hash: chain_hash_from_network("regtest".to_string()).unwrap(),
            temporary_contract_id: Some(offer_temp_id.clone()),
            contract_info: contract_info.into(),
            offer_collateral_sats: Amount::from_sat(100_000),
            party: ContractPartyParams {
                funding_pubkey: offerer_funding_pubkey,
                funding_inputs: vec![funding],
                payout_spk: offerer_script.clone(),
                payout_serial_id: Some(1),
                change_spk: offerer_script.clone(),
                change_serial_id: Some(2),
            },
            fund_output_serial_id: Some(3),
            fee_rate_per_vb: 2,
            cet_locktime: EVENT_MATURITY_EPOCH,
            refund_locktime: REFUND_LOCKTIME,
            contract_flags: 0,
        })
        .unwrap();

        // The acceptor contributes no inputs and no collateral.
        let accept_params = AcceptOfferParams {
            party: ContractPartyParams {
                funding_pubkey: acceptor_funding_pubkey,
                funding_inputs: vec![],
                payout_spk: acceptor_script.clone(),
                payout_serial_id: Some(4),
                change_spk: acceptor_script,
                change_serial_id: Some(5),
            },
            min_timeout_interval: 100,
            max_timeout_interval: 100_000,
            now_unix: NOW_UNIX,
        };

        SingleFundedOffer {
            offer,
            accept_params,
            offerer_descriptor,
            offerer_keys,
            offer_temp_id,
            acceptor_keys,
        }
    }

    /// The async lifecycle calls, driven to completion. Defined here so they
    /// shadow the glob-imported originals in this module and can be imported
    /// by the other test modules.
    pub(crate) fn sign_accept(
        offer: OfferMessage,
        accept: AcceptMessage,
        signers: Arc<Signers>,
    ) -> Result<SignResult, ContractError> {
        futures::executor::block_on(super::sign_accept(offer, accept, signers))
    }

    pub(crate) fn finalize_sign(
        offer: OfferMessage,
        accept: AcceptMessage,
        sign: SignMessage,
        signers: Arc<Signers>,
    ) -> Result<Transaction, ContractError> {
        futures::executor::block_on(super::finalize_sign(offer, accept, sign, signers))?.decode()
    }

    /// A party's signers: its contract keys and, if it funds anything, the
    /// descriptor wallet holding its inputs.
    pub(crate) fn signers(
        keys: Arc<dyn ContractSignerProvider>,
        descriptor: Option<&str>,
    ) -> Arc<Signers> {
        let signers = Signers::new(keys);
        match descriptor {
            Some(descriptor) => signers.with_wallet(
                crate::signer::DescriptorWallet::new(descriptor.to_string(), 1000).unwrap(),
            ),
            None => signers,
        }
    }

    /// `psbt` with every input `descriptor` controls signed, as a wallet
    /// outside the lifecycle calls would return it.
    pub(crate) fn wallet_signed(psbt: wire::Psbt, descriptor: &str) -> wire::Psbt {
        futures::executor::block_on(
            crate::signer::DescriptorWallet::new(descriptor.to_string(), 1000)
                .unwrap()
                .sign_funding_psbt(psbt),
        )
        .unwrap()
    }

    pub(crate) fn settled_cet(
        offer: OfferMessage,
        accept: AcceptMessage,
        sign: SignMessage,
        attestations: Vec<OracleAttestationRef>,
    ) -> Result<Transaction, ContractError> {
        crate::settlement::settle_cet(offer, accept, sign, attestations)?.decode()
    }

    pub(crate) fn settled_refund(
        offer: OfferMessage,
        accept: AcceptMessage,
        sign: SignMessage,
    ) -> Result<Transaction, ContractError> {
        crate::settlement::settle_refund(offer, accept, sign)?.decode()
    }

    /// A funded single-funded contract: the three wire messages, which are all
    /// settlement needs, plus the acceptor's provider for finalizing.
    struct FundedContract {
        offer: OfferMessage,
        accept: AcceptMessage,
        sign: SignMessage,
        acceptor_keys: Arc<ContractKeyProvider>,
    }

    /// Drives [`single_funded_offer`] through accept -> sign entirely through
    /// the FFI surface.
    fn single_funded_contract() -> FundedContract {
        let fixture = single_funded_offer();
        let offer = fixture.offer;
        let accept = accept_offer(
            offer.clone(),
            fixture.accept_params,
            signers(fixture.acceptor_keys.clone(), None),
        )
        .unwrap()
        .accept;

        // The offerer's wallet signs its input inside sign_accept; the
        // acceptor (no inputs) finalizes.
        let sign = sign_accept(
            offer.clone(),
            accept.clone(),
            signers(
                fixture.offerer_keys.clone(),
                Some(&fixture.offerer_descriptor),
            ),
        )
        .unwrap()
        .sign;

        FundedContract {
            offer,
            accept,
            sign,
            acceptor_keys: fixture.acceptor_keys,
        }
    }

    /// A contract funded before ddk 2.0.0-rc.3 published funding keys from the
    /// V0 derivation scheme. The provider derives V1 now, so such a contract can
    /// only still be signed if the sign paths select the scheme from the key the
    /// contract actually published — which is what `funding_secret_key_for`
    /// does. Without it every contract created before the upgrade would become
    /// unsignable at settlement, long after the upgrade shipped.
    // Naming V0 is a deprecation diagnostic; unlocking old contracts is exactly
    // what it is still there for.
    #[allow(deprecated)]
    #[test]
    fn settles_a_contract_funded_under_the_previous_key_scheme() {
        use ddk_contract::KeyScheme;

        let secp = Secp256k1::new();
        let path = DerivationPath::from_str("84h/1h/0h/0/0").unwrap();

        let offerer_master = Xpriv::new_master(NETWORK, &[3u8; 64]).unwrap();
        let offerer_script = p2wpkh_script(&secp, &offerer_master, &path);
        let offerer_descriptor = format!("wpkh({offerer_master}/84h/1h/0h/0/*)");
        let prev = previous_transaction(Amount::from_sat(200_000), offerer_script.clone());
        let funding = p2wpkh_coin(prev, 100).unwrap();
        let offerer_keys =
            ContractKeyProvider::from_xprv(offerer_master.encode().to_vec()).unwrap();
        let offer_temp_id = vec![0x5c; 32];

        let acceptor_master = Xpriv::new_master(NETWORK, &[4u8; 64]).unwrap();
        let acceptor_keys =
            ContractKeyProvider::from_xprv(acceptor_master.encode().to_vec()).unwrap();
        let acceptor_script = p2wpkh_script(&secp, &acceptor_master, &path);

        // Both parties' keys as the old release would have derived them. The
        // provider selects the scheme from the published key, so nothing has
        // to be registered for either.
        let legacy_key = |keys: &ContractKeyProvider, temp_id: &[u8]| {
            keys.inner
                .funding_secret_key_with_scheme(
                    to_array_32(temp_id, "temporary_contract_id").unwrap(),
                    KeyScheme::V0,
                )
                .unwrap()
        };
        let offerer_secret = legacy_key(&offerer_keys, &offer_temp_id);
        let acceptor_secret = legacy_key(&acceptor_keys, &offer_temp_id);
        assert_ne!(
            wire::PublicKey::from(offerer_secret.public_key(&secp)),
            offerer_keys.funding_pubkey(offer_temp_id.clone()).unwrap(),
            "the fixture is only meaningful while V0 and V1 disagree"
        );

        let offer = create_offer(CreateOfferParams {
            chain_hash: chain_hash_from_network("regtest".to_string()).unwrap(),
            temporary_contract_id: Some(offer_temp_id.clone()),
            contract_info: enum_contract_info().into(),
            offer_collateral_sats: Amount::from_sat(100_000),
            party: ContractPartyParams {
                funding_pubkey: offerer_secret.public_key(&secp).into(),
                funding_inputs: vec![funding],
                payout_spk: offerer_script.clone(),
                payout_serial_id: Some(1),
                change_spk: offerer_script.clone(),
                change_serial_id: Some(2),
            },
            fund_output_serial_id: Some(3),
            fee_rate_per_vb: 2,
            cet_locktime: EVENT_MATURITY_EPOCH,
            refund_locktime: REFUND_LOCKTIME,
            contract_flags: 0,
        })
        .unwrap();

        // Build the historical accept directly with DDK to keep the old-key
        // fixture independent of the provider-based signing implementation.
        let accept: AcceptMessage = ddk_contract::accept_offer(
            &offer.decode().unwrap(),
            RustAcceptOfferParams {
                party: RustPartyParams {
                    funding_pubkey: acceptor_secret.public_key(&secp),
                    funding_inputs: vec![],
                    payout_spk: acceptor_script.clone(),
                    payout_serial_id: Some(4),
                    change_spk: acceptor_script,
                    change_serial_id: Some(5),
                },
                min_timeout_interval: 100,
                max_timeout_interval: 100_000,
                now_unix: NOW_UNIX,
            },
            &acceptor_secret,
        )
        .unwrap()
        .accept
        .into();

        // The three paths that sign an existing contract, each given only the
        // restored provider and no derivation metadata on the signing calls.
        let sign = sign_accept(
            offer.clone(),
            accept.clone(),
            signers(offerer_keys.clone(), Some(&offerer_descriptor)),
        )
        .unwrap()
        .sign;

        let cet = settled_cet(
            offer.clone(),
            accept.clone(),
            sign.clone(),
            vec![attestation_ref("up")],
        )
        .unwrap();
        let refund = settled_refund(offer, accept, sign).unwrap();

        assert!(
            !cet.input[0].witness.is_empty(),
            "the CET's 2-of-2 witness is complete"
        );
        assert!(
            !refund.input[0].witness.is_empty(),
            "the refund's 2-of-2 witness is complete"
        );
    }

    // -----------------------------------------------------------------------
    // Settlement
    // -----------------------------------------------------------------------

    /// The attested outcome selects the CET. "up" pays the whole 100 000 sats
    /// to the offerer.
    #[test]
    fn settlement_builds_the_matching_cet() {
        let contract = single_funded_contract();

        let up = settled_cet(
            contract.offer.clone(),
            contract.accept.clone(),
            contract.sign.clone(),
            vec![attestation_ref("up")],
        )
        .unwrap();
        let cet = up.clone();

        assert_eq!(cet.input.len(), 1, "spends the 2-of-2 funding output");
        assert!(
            !cet.input[0].witness.is_empty(),
            "2-of-2 witness is complete"
        );
        assert_eq!(
            cet.output.len(),
            1,
            "\"up\" pays everything to one party, so the dust-value side is dropped"
        );

        // The other outcome is a different CET.
        let down = settled_cet(
            contract.offer.clone(),
            contract.accept.clone(),
            contract.sign.clone(),
            vec![attestation_ref("down")],
        )
        .unwrap();
        assert_ne!(down, up);
    }

    /// An attestation to an outcome the contract does not have resolves to no
    /// CET, and a forged one is rejected before it can select any.
    #[test]
    fn settlement_rejects_unusable_attestations() {
        let contract = single_funded_contract();

        let unknown_outcome = settled_cet(
            contract.offer.clone(),
            contract.accept.clone(),
            contract.sign.clone(),
            vec![attestation_ref("sideways")],
        );
        assert!(matches!(
            unknown_outcome,
            Err(ContractError::NoMatchingOutcome)
        ));

        // Same outcome, wrong oracle: the announcement it claims to come from is
        // the fixture's, so validation fails rather than producing a CET.
        let secp = Secp256k1::new();
        let impostor = Keypair::from_secret_key(&secp, &SecretKey::from_slice(&[77; 32]).unwrap());
        let mut forged = attestation("up");
        forged.oracle_public_key = XOnlyPublicKey::from_keypair(&impostor).0;
        let result = settled_cet(
            contract.offer.clone(),
            contract.accept.clone(),
            contract.sign.clone(),
            vec![OracleAttestationRef {
                oracle_index: 0,
                attestation: forged.into(),
            }],
        );
        assert!(matches!(
            result,
            Err(ContractError::InvalidAttestation { .. })
        ));

        // An out-of-range oracle index is reported the same way.
        let bad_index = settled_cet(
            contract.offer.clone(),
            contract.accept.clone(),
            contract.sign.clone(),
            vec![OracleAttestationRef {
                oracle_index: 3,
                attestation: attestation("up").into(),
            }],
        );
        assert!(matches!(
            bad_index,
            Err(ContractError::InvalidAttestation { .. })
        ));
    }

    /// The refund needs no oracle at all.
    #[test]
    fn settlement_builds_the_refund() {
        let contract = single_funded_contract();

        let refund = settled_refund(
            contract.offer.clone(),
            contract.accept.clone(),
            contract.sign.clone(),
        )
        .unwrap();
        assert_eq!(refund.input.len(), 1);
        assert!(!refund.input[0].witness.is_empty());
        assert_eq!(
            refund.lock_time.to_consensus_u32(),
            1_000,
            "carries the offer's refund_locktime"
        );
        // Single-funded: the accepter put up nothing, so only the offerer's
        // collateral comes back.
        assert_eq!(refund.output.len(), 1);
    }

    /// Prints the hex fixtures the ddk-rn example app embeds, so they can be
    /// regenerated rather than reverse-engineered when the fixture contract
    /// changes. Ignored: it asserts nothing and only exists to be run by hand
    /// with `cargo test print_example_fixtures -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn print_example_fixtures() {
        fn hex(bytes: &[u8]) -> String {
            bytes.iter().map(|b| format!("{b:02x}")).collect()
        }
        println!(
            "CONTRACT_INFO_HEX = {}",
            hex(&enum_contract_info().encode())
        );
        // 60 000 sats: what a contract spliced out of the 100 000 sat one above
        // is worth, used by the ddk-ts splice round-trip test.
        println!(
            "CONTRACT_INFO_60K_HEX = {}",
            hex(&enum_contract_info_with(Amount::from_sat(60_000)).encode())
        );
        // "sideways" is signed by the right oracle with the right nonce but is
        // not an outcome any of these contracts has, which is what selects the
        // NoMatchingOutcome path rather than InvalidAttestation.
        for outcome in ["up", "down", "sideways"] {
            println!(
                "ATTESTATION_{}_HEX = {}",
                outcome.to_uppercase(),
                hex(&attestation(outcome).encode())
            );
        }
    }

    #[test]
    fn contract_info_payouts_enum_table() {
        // The fixture is a two-outcome ("up"/"down") enum with 100k collateral.
        let payouts = contract_info_payouts(enum_contract_info().into()).unwrap();
        assert!(payouts.is_enum);
        assert_eq!(payouts.total_collateral_sats, Amount::from_sat(100_000));
        assert_eq!(payouts.rows.len(), 2);

        let up = payouts
            .rows
            .iter()
            .find(|row| row.outcome.as_deref() == Some("up"))
            .unwrap();
        assert_eq!(up.offer_payout_sats, Amount::from_sat(100_000));
        assert_eq!(up.accept_payout_sats, Amount::from_sat(0));
        assert!(up.range_start.is_none());

        let down = payouts
            .rows
            .iter()
            .find(|row| row.outcome.as_deref() == Some("down"))
            .unwrap();
        assert_eq!(down.offer_payout_sats, Amount::from_sat(0));
        assert_eq!(down.accept_payout_sats, Amount::from_sat(100_000));
    }

    /// A contract A and the offer of a contract B that splices A: B's only
    /// funding input spends A's 2-of-2 output. Both parties are the same wallets
    /// as in A, with new temporary ids.
    pub(crate) struct SpliceFixture {
        pub offer_b: OfferMessage,
        pub accept_b: AcceptMessage,
        /// What the acceptor accepted B with.
        pub accept_params_b: AcceptOfferParams,
        pub offerer_keys: Arc<ContractKeyProvider>,
        pub acceptor_keys: Arc<ContractKeyProvider>,
        /// What each party would find in its own store for contract A.
        pub prior_temp_id: Vec<u8>,
        pub prior_contract_id: Vec<u8>,
    }

    pub(crate) fn splice_fixture() -> SpliceFixture {
        let temp_id_a = vec![0xaa_u8; 32];
        let temp_id_b = vec![0xbb_u8; 32];

        // Contract A: a dual-funded 100k enum contract. Building the splice
        // input needs its offer, accept and sign messages; its funding
        // transaction need not be finalized.
        let offerer_a = build_party(11, [0xaa; 32], 100);
        let acceptor_a = build_party(22, [0xaa; 32], 200);
        let offer_a = create_offer(CreateOfferParams {
            chain_hash: chain_hash_from_network("regtest".to_string()).unwrap(),
            temporary_contract_id: Some(temp_id_a.clone()),
            contract_info: enum_contract_info().into(),
            offer_collateral_sats: Amount::from_sat(50_000), // accepter contributes the other 50k
            party: ffi_party(&offerer_a),
            fund_output_serial_id: Some(3),
            fee_rate_per_vb: 2,
            cet_locktime: EVENT_MATURITY_EPOCH,
            refund_locktime: REFUND_LOCKTIME,
            contract_flags: 0,
        })
        .unwrap();
        let accept_a = accept_offer(
            offer_a.clone(),
            AcceptOfferParams {
                party: ffi_party(&acceptor_a),
                min_timeout_interval: 100,
                max_timeout_interval: 100_000,
                now_unix: NOW_UNIX,
            },
            signers(acceptor_a.provider.clone(), None),
        )
        .unwrap()
        .accept;

        // The offerer's sign message: its contract id is what selects the fee
        // rule A's transactions are rebuilt under. Its wallet is the BIP84
        // descriptor over the seed `build_party` funded it from.
        let offerer_a_wallet = format!(
            "wpkh({}/84h/1h/0h/0/*)",
            Xpriv::new_master(NETWORK, &[11; 64]).unwrap()
        );
        let sign_a = sign_accept(
            offer_a.clone(),
            accept_a.clone(),
            signers(offerer_a.provider.clone(), Some(&offerer_a_wallet)),
        )
        .unwrap()
        .sign;

        let prior_contract_id = compute_contract_id(offer_a.clone(), accept_a.clone()).unwrap();

        // The splice input spends A's 2-of-2 funding output (value = A's 100k).
        let splice_input =
            create_dlc_splice_input(offer_a, accept_a, sign_a, Party::Offer, Some(900)).unwrap();

        // Contract B: single-funded by the offerer via the splice input
        // (splice-out).
        let offerer_b = build_party(11, [0xbb; 32], 300);
        let acceptor_b = build_party(22, [0xbb; 32], 400);
        let collateral_b = 60_000_u64; // 100k prior value - 40k spliced out

        let offer_b = create_offer(CreateOfferParams {
            chain_hash: chain_hash_from_network("regtest".to_string()).unwrap(),
            temporary_contract_id: Some(temp_id_b.clone()),
            contract_info: enum_contract_info_with(Amount::from_sat(collateral_b)).into(),
            offer_collateral_sats: Amount::from_sat(collateral_b),
            party: ContractPartyParams {
                funding_pubkey: offerer_b.rust.funding_pubkey.into(),
                funding_inputs: vec![splice_input],
                payout_spk: offerer_b.script.clone(),
                payout_serial_id: Some(1),
                change_spk: offerer_b.script.clone(),
                change_serial_id: Some(2),
            },
            fund_output_serial_id: Some(3),
            fee_rate_per_vb: 2,
            cet_locktime: EVENT_MATURITY_EPOCH,
            refund_locktime: REFUND_LOCKTIME,
            contract_flags: 0,
        })
        .unwrap();
        let accept_params_b = AcceptOfferParams {
            party: ContractPartyParams {
                funding_pubkey: acceptor_b.rust.funding_pubkey.into(),
                funding_inputs: vec![],
                payout_spk: acceptor_b.script.clone(),
                payout_serial_id: Some(4),
                change_spk: acceptor_b.script.clone(),
                change_serial_id: Some(5),
            },
            min_timeout_interval: 100,
            max_timeout_interval: 100_000,
            now_unix: NOW_UNIX,
        };
        let accept_b = accept_offer(
            offer_b.clone(),
            accept_params_b.clone(),
            signers(acceptor_b.provider.clone(), None),
        )
        .unwrap()
        .accept;

        SpliceFixture {
            offer_b,
            accept_b,
            accept_params_b,
            offerer_keys: offerer_b.provider,
            acceptor_keys: acceptor_b.provider,
            prior_temp_id: temp_id_a,
            prior_contract_id,
        }
    }

    // A splice-out rollover through the FFI. Both parties co-sign A's 2-of-2
    // through the provider, using the keys identified by the DLC input.
    #[test]
    fn splice_out_round_trip_via_ffi() {
        let splice = splice_fixture();

        // The accepting party learns which of its contracts is being spliced
        // from the offer alone.
        assert_eq!(
            spliced_contract_ids(splice.offer_b.clone()).unwrap(),
            vec![splice.prior_contract_id.clone()]
        );

        // Offerer signs its half of the prior 2-of-2 (no wallet inputs to sign).
        let sign = sign_accept(
            splice.offer_b.clone(),
            splice.accept_b.clone(),
            signers(splice.offerer_keys.clone(), None),
        )
        .unwrap()
        .sign;

        // Accepter completes the other half -> fully-signed funding transaction.
        let tx = finalize_sign(
            splice.offer_b,
            splice.accept_b,
            sign,
            signers(splice.acceptor_keys, None),
        )
        .unwrap();

        assert_eq!(tx.input.len(), 1, "the single splice funding input");
        assert!(
            !tx.input[0].witness.is_empty(),
            "splice input 2-of-2 is signed"
        );
    }

    /// The previous contract's key is derived from the splice input alone: a
    /// provider built from the seed signs with nothing registered, and one
    /// built from another seed fails at key lookup.
    #[test]
    fn splice_signing_derives_the_previous_key_from_the_input() {
        let splice = splice_fixture();
        let provider = |seed: u8| {
            ContractKeyProvider::from_xprv(
                Xpriv::new_master(NETWORK, &[seed; 64])
                    .unwrap()
                    .encode()
                    .to_vec(),
            )
            .unwrap()
        };
        let sign_with = |keys: Arc<ContractKeyProvider>| {
            sign_accept(
                splice.offer_b.clone(),
                splice.accept_b.clone(),
                signers(keys, None),
            )
        };
        let signed = sign_with(provider(11)).unwrap();
        verify_contract(splice.offer_b.clone(), splice.accept_b.clone(), signed.sign).unwrap();
        assert!(matches!(
            sign_with(provider(99)),
            Err(ContractError::Key { .. })
        ));
    }

    /// A single-funded contract created, funded and settled by ddk 2.0.0-rc.3,
    /// before ddk-dlc 2.0.0-rc.4 changed the single-funded CET fee rule (the
    /// same fixture ddk's own tests use).
    fn pre_rc4_fixture(name: &str) -> Vec<u8> {
        let line = include_str!("fixtures/pre_rc4_single_funded.txt")
            .lines()
            .find(|line| line.starts_with(&format!("{name} ")))
            .unwrap();
        let hex = line.split_once(' ').unwrap().1;
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn a_pre_rc4_contract_rebuilds_only_from_its_signed_messages() {
        fn read<T: lightning::util::ser::Readable>(name: &str) -> T {
            T::read(&mut lightning::io::Cursor::new(pre_rc4_fixture(name))).unwrap()
        }
        let txid = |txid: &wire::Txid| txid.decode().unwrap();
        let (offer, accept, sign) = (
            OfferMessage::from(read::<OfferDlc>("offer")),
            AcceptMessage::from(read::<AcceptDlc>("accept")),
            SignMessage::from(read::<SignDlc>("sign")),
        );
        let funding: bitcoin::Transaction =
            bitcoin::consensus::deserialize(&pre_rc4_fixture("funding_transaction")).unwrap();
        // Under the current rule the funding transaction differs, so settling
        // from the unsigned messages alone would sign the wrong transactions.
        let current = contract_transactions(offer.clone(), accept.clone(), None).unwrap();
        assert_ne!(txid(&current.fund_txid), funding.compute_txid());

        let signed =
            contract_transactions(offer.clone(), accept.clone(), Some(sign.clone())).unwrap();
        assert_eq!(txid(&signed.fund_txid), funding.compute_txid());

        // It verifies and finalizes too: the rule comes from the sign message.
        let verified = verify_contract(offer.clone(), accept.clone(), sign.clone()).unwrap();
        assert_eq!(
            txid(&verified.transactions.fund_txid),
            funding.compute_txid()
        );

        let input = create_dlc_splice_input(offer, accept, sign, Party::Offer, Some(900))
            .unwrap()
            .decode()
            .unwrap();
        let prev_tx: bitcoin::Transaction =
            bitcoin::consensus::deserialize(&input.prev_tx).unwrap();
        assert_eq!(prev_tx.compute_txid(), funding.compute_txid());
    }
}
