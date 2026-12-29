//! The pieces of a contract on their own, for a caller that builds the rest
//! itself: adaptor points, adaptor signatures, and the transactions.

use crate::contract::DlcTransactions;
use crate::error::ContractError;
use crate::external::AdaptorPoint;
use crate::wire::{
    self, to_array_32, AdaptorSignature, OfferMessage, PublicKey, Signature, Transaction, Txid,
};
use bitcoin::{Amount, OutPoint, ScriptBuf};
use secp256k1_zkp::{schnorr, EcdsaAdaptorSignature, Message, Scalar, Secp256k1, SecretKey};

/// The adaptor point of every CET adaptor signature a contract needs, in
/// signature order. The offer alone fixes them.
#[uniffi::export]
pub fn cet_adaptor_points(offer: OfferMessage) -> Result<Vec<AdaptorPoint>, ContractError> {
    let points = ddk::contract::advanced::cet_adaptor_points(&offer.decode()?)?;
    Ok(points.iter().map(AdaptorPoint::from).collect())
}

/// CETs and the adaptor signatures to make or check over them.
#[derive(Clone, uniffi::Record)]
pub struct CetAdaptors {
    pub cets: Vec<Transaction>,
    /// One entry per adaptor signature, in signature order.
    pub points: Vec<AdaptorPoint>,
    /// The 2-of-2 script of the funding output the CETs spend.
    pub funding_witness_script: ScriptBuf,
    /// The amount in that output.
    pub fund_value: Amount,
}

impl CetAdaptors {
    /// The digest and adaptor point of each signature, in order.
    fn messages(&self) -> Result<Vec<(Message, secp256k1_zkp::PublicKey)>, ContractError> {
        let sighashes = self
            .cets
            .iter()
            .map(|cet| {
                Ok(ddk_dlc::util::get_sig_hash_msg(
                    &cet.decode()?,
                    0,
                    &self.funding_witness_script,
                    self.fund_value,
                )?)
            })
            .collect::<Result<Vec<_>, ContractError>>()?;
        self.points
            .iter()
            .map(|point| {
                let (cet_index, point) = point.decode()?;
                let sighash =
                    sighashes
                        .get(cet_index)
                        .ok_or_else(|| ContractError::InvalidArgument {
                            message: format!("no CET has index {cet_index}"),
                        })?;
                Ok((*sighash, point))
            })
            .collect()
    }
}

/// Makes one 162-byte adaptor signature per adaptor point.
#[uniffi::export]
pub fn sign_cet_adaptors(
    adaptors: CetAdaptors,
    secret_key: wire::SecretKey,
) -> Result<Vec<AdaptorSignature>, ContractError> {
    let secp = Secp256k1::new();
    let secret_key = secret_key.decode()?;
    Ok(adaptors
        .messages()?
        .iter()
        .map(|(message, point)| {
            EcdsaAdaptorSignature::encrypt_no_aux_rand(&secp, message, &secret_key, point).into()
        })
        .collect())
}

/// Checks a set of adaptor signatures by one key. Fails unless there is exactly
/// one valid signature for every adaptor point.
#[uniffi::export]
pub fn verify_cet_adaptors(
    adaptors: CetAdaptors,
    public_key: PublicKey,
    signatures: Vec<AdaptorSignature>,
) -> Result<(), ContractError> {
    let public_key = public_key.decode()?;
    let messages = adaptors.messages()?;
    if signatures.len() != messages.len() {
        return Err(ContractError::InvalidSignature {
            message: format!(
                "expected {} CET adaptor signatures, got {}",
                messages.len(),
                signatures.len()
            ),
        });
    }
    let secp = Secp256k1::new();
    for (index, ((message, point), signature)) in messages.iter().zip(&signatures).enumerate() {
        signature
            .decode()?
            .verify(&secp, message, &public_key, point)
            .map_err(|e| ContractError::InvalidSignature {
                message: format!("CET adaptor signature {index}: {e}"),
            })?;
    }
    Ok(())
}

/// Decrypts an adaptor signature with the oracles' attestation signatures of
/// the outcome it is encrypted to: every 64-byte Schnorr signature, of every
/// oracle whose outcome the adaptor point combines.
#[uniffi::export]
pub fn decrypt_adaptor_signature(
    signature: AdaptorSignature,
    oracle_signatures: Vec<Vec<u8>>,
) -> Result<Signature, ContractError> {
    let oracle_signatures = oracle_signatures
        .iter()
        .map(|bytes| schnorr::Signature::from_slice(bytes).map_err(bad_oracle_signature))
        .collect::<Result<Vec<_>, _>>()?;
    let decrypted = signature
        .decode()?
        .decrypt(&oracle_secret(&oracle_signatures)?)
        .map_err(|e| ContractError::Dlc {
            message: format!("could not decrypt the adaptor signature: {e}"),
        })?;
    Ok(decrypted.into())
}

/// The secret that decrypts an adaptor signature: the sum of the oracle
/// signatures' `s` values.
pub(crate) fn oracle_secret<'a>(
    signatures: impl IntoIterator<Item = &'a schnorr::Signature>,
) -> Result<SecretKey, ContractError> {
    let mut secret: Option<SecretKey> = None;
    for signature in signatures {
        let (_, s) = ddk_dlc::secp_utils::schnorrsig_decompose(signature)?;
        let s = SecretKey::from_slice(s).map_err(bad_oracle_signature)?;
        secret = Some(match secret {
            None => s,
            Some(sum) => sum
                .add_tweak(&Scalar::from(s))
                .map_err(bad_oracle_signature)?,
        });
    }
    secret.ok_or_else(|| ContractError::InvalidAttestation {
        message: "no oracle signatures".to_string(),
    })
}

fn bad_oracle_signature(error: impl std::fmt::Display) -> ContractError {
    ContractError::InvalidAttestation {
        message: format!("invalid oracle signature: {error}"),
    }
}

/// A wallet coin funding a contract.
#[derive(Clone, uniffi::Record)]
pub struct TxInputInfo {
    pub txid: Txid,
    pub vout: u32,
    /// The witness program of a P2SH-wrapped coin.
    pub redeem_script: Option<ScriptBuf>,
    pub max_witness_len: u32,
    pub serial_id: u64,
}

/// A previous contract's funding output funding a contract.
#[derive(Clone, uniffi::Record)]
pub struct DlcInputInfo {
    pub fund_tx: Transaction,
    pub fund_vout: u32,
    pub local_fund_pubkey: PublicKey,
    pub remote_fund_pubkey: PublicKey,
    pub fund_amount: Amount,
    pub max_witness_len: u32,
    pub input_serial_id: u64,
    /// The previous contract's 32-byte id.
    pub contract_id: Vec<u8>,
}

/// One party's side of the transactions to build.
#[derive(Clone, uniffi::Record)]
pub struct PartyParams {
    pub fund_pubkey: PublicKey,
    pub change_script_pubkey: ScriptBuf,
    pub change_serial_id: u64,
    pub payout_script_pubkey: ScriptBuf,
    pub payout_serial_id: u64,
    pub inputs: Vec<TxInputInfo>,
    /// Previous contracts this party splices in.
    pub dlc_inputs: Vec<DlcInputInfo>,
    /// The sum of every input's value.
    pub input_amount: Amount,
    pub collateral: Amount,
}

/// What each party is paid in one outcome.
#[derive(Clone, uniffi::Record)]
pub struct Payout {
    pub offer: Amount,
    pub accept: Amount,
}

/// The fee rule a contract's transactions are built with. The two differ only
/// when one party funds the whole contract.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeeRule {
    /// The party funding the whole contract also pays the CET fee for the
    /// counterparty's payout output. The rule since ddk-dlc 2.0.0-rc.4, and
    /// the only one a new contract may be created with.
    CounterpartyPayout,
    /// The rule before ddk-dlc 2.0.0-rc.4: each party's CET fee prices only
    /// its own payout output. Use it only to rebuild a contract created under
    /// that rule, to settle or splice it.
    OwnPayoutOnly,
}

impl From<FeeRule> for ddk_dlc::FeeRule {
    fn from(rule: FeeRule) -> Self {
        match rule {
            FeeRule::CounterpartyPayout => Self::CounterpartyPayout,
            FeeRule::OwnPayoutOnly => Self::OwnPayoutOnly,
        }
    }
}

/// Parameters for [`build_dlc_transactions`].
#[derive(Clone, uniffi::Record)]
pub struct BuildDlcTransactionsParams {
    pub offer: PartyParams,
    pub accept: PartyParams,
    /// One payout per CET, in CET order.
    pub payouts: Vec<Payout>,
    pub fee_rate_per_vb: u64,
    pub fund_locktime: u32,
    pub cet_locktime: u32,
    pub refund_locktime: u32,
    pub fund_output_serial_id: u64,
    pub contract_flags: u8,
    /// The current rule when omitted.
    pub fee_rule: Option<FeeRule>,
}

/// Builds a contract's transactions from each party's coins and scripts. With
/// messages at hand, use `contract_transactions` instead.
#[uniffi::export]
pub fn build_dlc_transactions(
    params: BuildDlcTransactionsParams,
) -> Result<DlcTransactions, ContractError> {
    let splices = !params.offer.dlc_inputs.is_empty() || !params.accept.dlc_inputs.is_empty();
    ddk_dlc::util::validate_fee_rate(params.fee_rate_per_vb)?;
    ensure_buildable(&params, splices)?;
    let fee_rule = params.fee_rule.unwrap_or(FeeRule::CounterpartyPayout);
    let offer = params.offer.into_rust()?;
    let accept = params.accept.into_rust()?;
    let payouts = params
        .payouts
        .iter()
        .map(|payout| ddk_dlc::Payout {
            offer: payout.offer,
            accept: payout.accept,
        })
        .collect::<Vec<_>>();
    let build = if splices {
        ddk_dlc::create_spliced_dlc_transactions_with_fee_rule
    } else {
        ddk_dlc::create_dlc_transactions_with_fee_rule
    };
    let transactions = build(
        &offer,
        &accept,
        &payouts,
        params.refund_locktime,
        params.fee_rate_per_vb,
        params.fund_locktime,
        params.cet_locktime,
        params.fund_output_serial_id,
        params.contract_flags,
        fee_rule.into(),
        accept.payout_script_pubkey.len(),
    )?;
    Ok(transactions.into())
}

/// Turns down what ddk-dlc's builder panics on or silently builds wrong.
fn ensure_buildable(
    params: &BuildDlcTransactionsParams,
    splices: bool,
) -> Result<(), ContractError> {
    let invalid = |message: &str| {
        Err(ContractError::InvalidArgument {
            message: message.to_string(),
        })
    };
    let (offer, accept) = (&params.offer, &params.accept);
    let total = offer.collateral.checked_add(accept.collateral);
    if total.is_none_or(|total| total < ddk_dlc::DUST_LIMIT) {
        return invalid("the total collateral overflows or is below the dust limit");
    }
    for party in [offer, accept] {
        if party.collateral == Amount::ZERO && party.input_amount != Amount::ZERO {
            return invalid("a party without collateral cannot contribute inputs");
        }
        // The spliced builder takes a longer witness to mean a splice input it
        // has already counted, and drops the coin.
        if splices
            && party
                .inputs
                .iter()
                .any(|input| input.max_witness_len as usize > ddk_dlc::P2WPKH_WITNESS_SIZE)
        {
            return invalid("a splice can only be combined with P2WPKH coins");
        }
    }
    Ok(())
}

impl PartyParams {
    fn into_rust(self) -> Result<ddk_dlc::PartyParams, ContractError> {
        Ok(ddk_dlc::PartyParams {
            fund_pubkey: self.fund_pubkey.decode()?,
            change_script_pubkey: self.change_script_pubkey,
            change_serial_id: self.change_serial_id,
            payout_script_pubkey: self.payout_script_pubkey,
            payout_serial_id: self.payout_serial_id,
            inputs: self
                .inputs
                .into_iter()
                .map(|input| {
                    Ok(ddk_dlc::TxInputInfo {
                        outpoint: OutPoint::new(input.txid.decode()?, input.vout),
                        max_witness_len: input.max_witness_len as usize,
                        redeem_script: input.redeem_script.unwrap_or_default(),
                        serial_id: input.serial_id,
                    })
                })
                .collect::<Result<_, ContractError>>()?,
            dlc_inputs: self
                .dlc_inputs
                .into_iter()
                .map(|input| {
                    Ok(ddk_dlc::dlc_input::DlcInputInfo {
                        fund_tx: input.fund_tx.decode()?,
                        fund_vout: input.fund_vout,
                        local_fund_pubkey: input.local_fund_pubkey.decode()?,
                        remote_fund_pubkey: input.remote_fund_pubkey.decode()?,
                        fund_amount: input.fund_amount,
                        max_witness_len: input.max_witness_len as usize,
                        input_serial_id: input.input_serial_id,
                        contract_id: to_array_32(&input.contract_id, "contract_id")?,
                    })
                })
                .collect::<Result<_, ContractError>>()?,
            input_amount: self.input_amount,
            collateral: self.collateral,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::tests::{attestation_ref, single_funded_offer, splice_fixture};
    use crate::contract::{contract_transactions, DlcTransactions};
    use crate::external::accept_request;
    use crate::signer::sign_contract;
    use bitcoin::hashes::Hash;
    use ddk_messages::{AcceptDlc, OfferDlc};

    /// The fixture contract's CETs and points, taken from its messages, and the
    /// key of the accepting party.
    fn adaptors() -> (CetAdaptors, SecretKey) {
        let fixture = single_funded_offer();
        let request = accept_request(fixture.offer.clone(), fixture.accept_params.party).unwrap();
        let refund = request.contract.refund.decode().unwrap();
        let output = refund.inputs[0].witness_utxo.clone().unwrap();
        let temp_id = fixture.offer.decode().unwrap().temporary_contract_id;
        (
            CetAdaptors {
                cets: request
                    .contract
                    .cets
                    .iter()
                    .map(|cet| cet.decode().unwrap().unsigned_tx.into())
                    .collect(),
                points: cet_adaptor_points(fixture.offer).unwrap(),
                funding_witness_script: refund.inputs[0].witness_script.clone().unwrap(),
                fund_value: output.value,
            },
            fixture
                .acceptor_keys
                .inner
                .funding_secret_key(temp_id)
                .unwrap(),
        )
    }

    /// Making the adaptor signatures piece by piece gives what the lifecycle
    /// makes, and the attestation of an outcome decrypts only that outcome's.
    #[test]
    fn adaptor_signatures_from_the_pieces_match_the_lifecycle() {
        let fixture = single_funded_offer();
        let (adaptors, key) = adaptors();
        let public_key = PublicKey::from(key.public_key(&Secp256k1::new()));
        let signatures = sign_cet_adaptors(adaptors.clone(), key.into()).unwrap();
        let request = accept_request(fixture.offer, fixture.accept_params.party).unwrap();
        assert_eq!(
            signatures,
            sign_contract(request.contract, key.into())
                .unwrap()
                .cet_adaptor_signatures
        );
        verify_cet_adaptors(adaptors.clone(), public_key.clone(), signatures.clone()).unwrap();

        let attested = attestation_ref("up").attestation.decode().unwrap();
        let oracle_signatures = vec![attested.signatures[0].serialize().to_vec()];
        let messages = adaptors.messages().unwrap();
        let verifies = |index: usize| {
            let signature =
                decrypt_adaptor_signature(signatures[index].clone(), oracle_signatures.clone())
                    .unwrap()
                    .decode()
                    .unwrap();
            Secp256k1::new()
                .verify_ecdsa(
                    &messages[index].0,
                    &signature,
                    &public_key.decode().unwrap(),
                )
                .is_ok()
        };
        assert!(verifies(0), "\"up\" is attested");
        assert!(!verifies(1), "\"down\" is not");
    }

    /// A set that is short, long, reordered or by another key is refused. A
    /// short one matters most: an outcome without a signature cannot be settled.
    #[test]
    fn adaptor_verification_needs_every_signature() {
        let (adaptors, key) = adaptors();
        let public_key = PublicKey::from(key.public_key(&Secp256k1::new()));
        let valid = sign_cet_adaptors(adaptors.clone(), key.into()).unwrap();
        let reversed = valid.iter().rev().cloned().collect::<Vec<_>>();
        let long = [valid.clone(), valid[..1].to_vec()].concat();
        for signatures in [vec![], valid[..1].to_vec(), long, reversed] {
            assert!(matches!(
                verify_cet_adaptors(adaptors.clone(), public_key.clone(), signatures),
                Err(ContractError::InvalidSignature { .. })
            ));
        }
        let stranger = SecretKey::from_slice(&[7; 32]).unwrap();
        let foreign = sign_cet_adaptors(adaptors.clone(), stranger.into()).unwrap();
        assert!(verify_cet_adaptors(adaptors, public_key, foreign).is_err());
    }

    /// Attestations come from outside the process, so a malformed one is an
    /// error in any position.
    #[test]
    fn malformed_oracle_signatures_are_errors() {
        let (adaptors, key) = adaptors();
        let signature = sign_cet_adaptors(adaptors, key.into()).unwrap()[0].clone();
        let good = attestation_ref("up")
            .attestation
            .decode()
            .unwrap()
            .signatures[0]
            .serialize()
            .to_vec();
        let zero_s = [good[..32].to_vec(), vec![0; 32]].concat();
        for oracle_signatures in [vec![], vec![vec![1; 10]], vec![good, zero_s]] {
            assert!(matches!(
                decrypt_adaptor_signature(signature.clone(), oracle_signatures),
                Err(ContractError::InvalidAttestation { .. })
            ));
        }
    }

    /// The builder's parameters for the contract two messages describe.
    fn params_from_messages(offer: &OfferDlc, accept: &AcceptDlc) -> BuildDlcTransactionsParams {
        let total = offer.get_total_collateral();
        let coins = |inputs: &[ddk_messages::FundingInput]| {
            let mut party = (vec![], vec![], Amount::ZERO);
            for input in inputs {
                let previous: bitcoin::Transaction =
                    bitcoin::consensus::deserialize(&input.prev_tx).unwrap();
                party.2 += previous.output[input.prev_tx_vout as usize].value;
                match &input.dlc_input {
                    None => party.0.push(TxInputInfo {
                        txid: previous.compute_txid().into(),
                        vout: input.prev_tx_vout,
                        redeem_script: None,
                        max_witness_len: input.max_witness_len as u32,
                        serial_id: input.input_serial_id,
                    }),
                    Some(dlc_input) => party.1.push(DlcInputInfo {
                        fund_amount: previous.output[input.prev_tx_vout as usize].value,
                        fund_tx: previous.into(),
                        fund_vout: input.prev_tx_vout,
                        local_fund_pubkey: dlc_input.local_fund_pubkey.into(),
                        remote_fund_pubkey: dlc_input.remote_fund_pubkey.into(),
                        max_witness_len: input.max_witness_len as u32,
                        input_serial_id: input.input_serial_id,
                        contract_id: dlc_input.contract_id.to_vec(),
                    }),
                }
            }
            party
        };
        let (offer_inputs, offer_dlc_inputs, offer_amount) = coins(&offer.funding_inputs);
        let (accept_inputs, accept_dlc_inputs, accept_amount) = coins(&accept.funding_inputs);
        BuildDlcTransactionsParams {
            offer: PartyParams {
                fund_pubkey: offer.funding_pubkey.into(),
                change_script_pubkey: offer.change_spk.clone(),
                change_serial_id: offer.change_serial_id,
                payout_script_pubkey: offer.payout_spk.clone(),
                payout_serial_id: offer.payout_serial_id,
                inputs: offer_inputs,
                dlc_inputs: offer_dlc_inputs,
                input_amount: offer_amount,
                collateral: offer.offer_collateral,
            },
            accept: PartyParams {
                fund_pubkey: accept.funding_pubkey.into(),
                change_script_pubkey: accept.change_spk.clone(),
                change_serial_id: accept.change_serial_id,
                payout_script_pubkey: accept.payout_spk.clone(),
                payout_serial_id: accept.payout_serial_id,
                inputs: accept_inputs,
                dlc_inputs: accept_dlc_inputs,
                input_amount: accept_amount,
                collateral: accept.accept_collateral,
            },
            payouts: vec![
                Payout {
                    offer: total,
                    accept: Amount::ZERO,
                },
                Payout {
                    offer: Amount::ZERO,
                    accept: total,
                },
            ],
            fee_rate_per_vb: offer.fee_rate_per_vb,
            fund_locktime: 0,
            cet_locktime: offer.cet_locktime,
            refund_locktime: offer.refund_locktime,
            fund_output_serial_id: offer.fund_output_serial_id,
            contract_flags: offer.contract_flags,
            fee_rule: None,
        }
    }

    fn txids(transactions: &DlcTransactions) -> Vec<bitcoin::Txid> {
        [&transactions.fund, &transactions.refund]
            .into_iter()
            .chain(&transactions.cets)
            .map(|transaction| transaction.decode().unwrap().compute_txid())
            .collect()
    }

    /// One builder covers a plain contract and a splice, and builds the same
    /// transactions the messages do.
    #[test]
    fn the_builder_agrees_with_the_messages() {
        let fixture = single_funded_offer();
        let accept = crate::contract::accept_offer(
            fixture.offer.clone(),
            fixture.accept_params,
            crate::contract::tests::signers(fixture.acceptor_keys, None),
        )
        .unwrap()
        .accept;
        let splice = splice_fixture();
        for (offer, accept) in [(fixture.offer, accept), (splice.offer_b, splice.accept_b)] {
            let built = build_dlc_transactions(params_from_messages(
                &offer.decode().unwrap(),
                &accept.decode().unwrap(),
            ))
            .unwrap();
            let expected = contract_transactions(offer, accept, None).unwrap();
            assert_eq!(txids(&built), txids(&expected));
            assert_eq!(built.fund_vout, expected.fund_vout);
        }
    }

    /// ddk-dlc panics on the first two and drops the coin of the third.
    #[test]
    fn the_builder_refuses_what_it_cannot_build() {
        let splice = splice_fixture();
        let valid = params_from_messages(
            &splice.offer_b.decode().unwrap(),
            &splice.accept_b.decode().unwrap(),
        );

        let mut unfunded_party_with_coins = valid.clone();
        unfunded_party_with_coins.accept.input_amount = Amount::from_sat(5_000);
        let mut dust = valid.clone();
        dust.offer.collateral = Amount::from_sat(500);
        let mut dropped_coin = valid;
        dropped_coin.offer.inputs.push(TxInputInfo {
            txid: bitcoin::Txid::from_byte_array([3; 32]).into(),
            vout: 1,
            redeem_script: None,
            max_witness_len: 220,
            serial_id: 1,
        });
        for params in [unfunded_party_with_coins, dust, dropped_coin] {
            assert!(matches!(
                build_dlc_transactions(params),
                Err(ContractError::InvalidArgument { .. })
            ));
        }
    }
}
