//! Signing by a signer outside this process: a custody vault that needs a
//! person to approve, a hardware wallet, another device.
//!
//! Each step that signs is a pair. The request says exactly what to sign, as
//! PSBTs and adaptor points; the completion verifies what the signer returned
//! and builds the message.
//!
//! | Step | Request | Completion |
//! |------|---------|------------|
//! | accept an offer | [`accept_request`] | [`complete_accept`] |
//! | sign the accept | [`sign_request`] | [`complete_sign`] |
//! | finalize the funding | [`finalize_request`] | [`complete_finalize`] |
//!
//! Nothing has to be kept in memory between the two halves. Completion makes
//! the request again from its arguments, so store those, and complete after a
//! restart or on another device.
//!
//! Wallet inputs and splice halves both come back in the funding PSBT: a
//! wallet input signed or finalized, a splice input with this party's partial
//! signature on it.

use crate::contract::{AcceptResult, ContractPartyParams, SignResult};
use crate::error::ContractError;
use crate::signer::ContractKeyRequest;
use crate::wire::{
    AcceptMessage, AdaptorSignature, OfferMessage, Psbt, PublicKey, SignMessage, Signature,
    Transaction,
};
use bitcoin::{Amount, ScriptBuf};
use ddk::contract::{advanced, external as ddk_external};
use ddk_messages::OfferDlc;

/// One adaptor signature to make: which CET it signs, and the point it is
/// encrypted to. The point is the oracle outcome that CET pays out on.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct AdaptorPoint {
    /// The CET's index in the contract's CETs.
    pub cet_index: u32,
    /// The 33-byte adaptor point.
    pub point: PublicKey,
}

/// Everything one party's contract key signs in one step.
#[derive(Clone, uniffi::Record)]
pub struct ContractSigningRequest {
    /// The key that must sign.
    pub key: ContractKeyRequest,
    /// The refund transaction, spending the 2-of-2 funding output.
    pub refund: Psbt,
    /// Every CET, each spending the 2-of-2 funding output.
    pub cets: Vec<Psbt>,
    /// The adaptor signatures to make, in the order to return them. A CET
    /// appears once for every combination of oracle outcomes that settles to it.
    pub adaptor_points: Vec<AdaptorPoint>,
}

/// A signer's answer to a [`ContractSigningRequest`].
#[derive(Clone, uniffi::Record)]
pub struct ContractSignatures {
    /// The 64-byte compact (R‖S) signature of the refund, SIGHASH_ALL. A PSBT
    /// signer's `partialSig` is this in DER with a sighash byte:
    /// `script.signature.decode(partialSig.signature).signature`.
    pub refund_signature: Signature,
    /// The 162-byte adaptor signatures, one per `adaptor_points` entry.
    pub cet_adaptor_signatures: Vec<AdaptorSignature>,
}

/// A wallet input this party signs in the funding PSBT.
#[derive(Clone, uniffi::Record)]
pub struct WalletInput {
    /// The input's index in the funding transaction.
    pub input_index: u32,
    pub input_serial_id: u64,
    /// The amount the input spends.
    pub value: Amount,
    /// The script the input spends.
    pub script_pubkey: ScriptBuf,
}

/// A splice input this party signs one half of, with its key of the previous
/// contract.
#[derive(Clone, uniffi::Record)]
pub struct SpliceInput {
    /// The input's index in the funding transaction.
    pub input_index: u32,
    pub input_serial_id: u64,
    /// The key that must sign: this party's key in the previous contract.
    pub key: ContractKeyRequest,
}

/// The funding PSBT and the inputs of it this party signs.
#[derive(Clone, uniffi::Record)]
pub struct FundingSigningRequest {
    pub psbt: Psbt,
    pub wallet_inputs: Vec<WalletInput>,
    /// Empty unless the offer splices a contract.
    pub splice_inputs: Vec<SpliceInput>,
}

/// What the accepting party signs to accept an offer.
#[derive(Clone, uniffi::Record)]
pub struct AcceptRequest {
    /// The party the request was made with, its omitted serial ids drawn.
    /// Store it: [`complete_accept`] needs these exact values.
    pub party: ContractPartyParams,
    pub contract: ContractSigningRequest,
    /// This party's funding inputs. Sign them now, or leave them for
    /// [`finalize_request`].
    pub funding: FundingSigningRequest,
}

/// What the offering party signs to answer an accept.
#[derive(Clone, uniffi::Record)]
pub struct SignRequest {
    pub contract: ContractSigningRequest,
    pub funding: FundingSigningRequest,
}

/// Says what the accepting party signs to accept an offer.
///
/// Checks the offer's structure but not its timeouts or the caller's clock:
/// call `validate_offer` first.
#[uniffi::export]
pub fn accept_request(
    offer: OfferMessage,
    party: ContractPartyParams,
) -> Result<AcceptRequest, ContractError> {
    let offer = offer.decode()?;
    let request = ddk_external::accept_request(&offer, party.clone().try_into()?)?;
    Ok(AcceptRequest {
        party: ContractPartyParams {
            payout_serial_id: Some(request.payout_serial_id()),
            change_serial_id: Some(request.change_serial_id()),
            ..party
        },
        contract: ContractSigningRequest::new(&offer, request.contract()),
        funding: FundingSigningRequest::new(&offer, request.funding())?,
    })
}

/// Verifies the accepting party's signatures and builds the accept message.
///
/// `party` is the one [`accept_request`] returned. `funding_psbt` is the
/// request's, with whatever funding inputs the signer signed; keep the result's
/// `funding_psbt` to finalize from it.
#[uniffi::export]
pub fn complete_accept(
    offer: OfferMessage,
    party: ContractPartyParams,
    signatures: ContractSignatures,
    funding_psbt: Psbt,
) -> Result<AcceptResult, ContractError> {
    // Drawing them here would build other transactions than the ones signed.
    if party.payout_serial_id.is_none() || party.change_serial_id.is_none() {
        return Err(ContractError::InvalidArgument {
            message:
                "complete an accept with the party its request returned: a serial id is missing"
                    .to_string(),
        });
    }
    let offer = offer.decode()?;
    let request = ddk_external::accept_request(&offer, party.try_into()?)?;
    let result =
        ddk_external::complete_accept(request, signatures.try_into()?, &funding_psbt.decode()?)?;
    Ok(AcceptResult::new(&offer, result))
}

/// Verifies an accept message and says what the offering party signs.
#[uniffi::export]
pub fn sign_request(
    offer: OfferMessage,
    accept: AcceptMessage,
) -> Result<SignRequest, ContractError> {
    let offer = offer.decode()?;
    let request = ddk_external::sign_request(&offer, &accept.decode()?)?;
    Ok(SignRequest {
        contract: ContractSigningRequest::new(&offer, request.contract()),
        funding: FundingSigningRequest::new(&offer, request.funding())?,
    })
}

/// Verifies the offering party's signatures and builds the sign message.
#[uniffi::export]
pub fn complete_sign(
    offer: OfferMessage,
    accept: AcceptMessage,
    signatures: ContractSignatures,
    funding_psbt: Psbt,
) -> Result<SignResult, ContractError> {
    let offer = offer.decode()?;
    let request = ddk_external::sign_request(&offer, &accept.decode()?)?;
    let result =
        ddk_external::complete_sign(request, signatures.try_into()?, &funding_psbt.decode()?)?;
    Ok(SignResult::new(&offer, result))
}

/// Verifies the whole signed contract, as `verify_contract` does, and says what
/// the accepting party signs to complete the funding transaction.
#[uniffi::export]
pub fn finalize_request(
    offer: OfferMessage,
    accept: AcceptMessage,
    sign: SignMessage,
) -> Result<FundingSigningRequest, ContractError> {
    let offer = offer.decode()?;
    let request = ddk_external::finalize_request(&offer, &accept.decode()?, &sign.decode()?)?;
    FundingSigningRequest::new(&offer, request.funding())
}

/// Verifies the accepting party's funding signatures and completes the funding
/// transaction, ready to broadcast. With nothing for this party to sign, pass
/// the request's PSBT back as it is.
#[uniffi::export]
pub fn complete_finalize(
    offer: OfferMessage,
    accept: AcceptMessage,
    sign: SignMessage,
    funding_psbt: Psbt,
) -> Result<Transaction, ContractError> {
    let request =
        ddk_external::finalize_request(&offer.decode()?, &accept.decode()?, &sign.decode()?)?;
    Ok(ddk_external::complete_finalize(request, &funding_psbt.decode()?)?.into())
}

/// The contract funding key a request asks for, named the way a provider looks
/// it up.
pub(crate) fn contract_key(
    offer: &OfferDlc,
    request: &ddk_external::ContractSigningRequest,
) -> ContractKeyRequest {
    let funding_outpoint = request.refund.unsigned_tx.input[0].previous_output;
    ContractKeyRequest {
        funding_pubkey: request.funding_pubkey.into(),
        temporary_contract_id: offer.temporary_contract_id.to_vec(),
        contract_id: advanced::contract_id_from_outpoint(
            funding_outpoint,
            &offer.temporary_contract_id,
        )
        .to_vec(),
    }
}

/// The previous contract's key a splice input asks for.
pub(crate) fn splice_key(
    offer: &OfferDlc,
    input: &ddk_external::SpliceInputToSign,
) -> Result<ContractKeyRequest, ContractError> {
    let previous_contract_id = offer
        .funding_inputs
        .iter()
        .find(|candidate| candidate.input_serial_id == input.input_serial_id)
        .and_then(|candidate| candidate.dlc_input.as_ref())
        .map(|dlc_input| dlc_input.contract_id.to_vec())
        .ok_or_else(|| ContractError::InvalidOffer {
            message: format!("no splice input has serial id {}", input.input_serial_id),
        })?;
    Ok(ContractKeyRequest {
        funding_pubkey: input.funding_pubkey.into(),
        temporary_contract_id: input.temporary_contract_id.to_vec(),
        contract_id: previous_contract_id,
    })
}

impl ContractSigningRequest {
    fn new(offer: &OfferDlc, request: &ddk_external::ContractSigningRequest) -> Self {
        Self {
            key: contract_key(offer, request),
            refund: request.refund.clone().into(),
            cets: request.cets.iter().cloned().map(Psbt::from).collect(),
            adaptor_points: request
                .adaptor_points
                .iter()
                .map(AdaptorPoint::from)
                .collect(),
        }
    }
}

impl From<&(usize, secp256k1_zkp::PublicKey)> for AdaptorPoint {
    fn from((cet_index, point): &(usize, secp256k1_zkp::PublicKey)) -> Self {
        Self {
            cet_index: *cet_index as u32,
            point: (*point).into(),
        }
    }
}

impl AdaptorPoint {
    pub(crate) fn decode(&self) -> Result<(usize, secp256k1_zkp::PublicKey), ContractError> {
        Ok((self.cet_index as usize, self.point.decode()?))
    }
}

impl FundingSigningRequest {
    fn new(
        offer: &OfferDlc,
        request: &ddk_external::FundingSigningRequest,
    ) -> Result<Self, ContractError> {
        Ok(Self {
            psbt: request.psbt.clone().into(),
            wallet_inputs: request
                .wallet_inputs
                .iter()
                .map(|input| WalletInput {
                    input_index: input.input_index as u32,
                    input_serial_id: input.input_serial_id,
                    value: input.prevout.value,
                    script_pubkey: input.prevout.script_pubkey.clone(),
                })
                .collect(),
            splice_inputs: request
                .splice_inputs
                .iter()
                .map(|input| {
                    Ok(SpliceInput {
                        input_index: input.input_index as u32,
                        input_serial_id: input.input_serial_id,
                        key: splice_key(offer, input)?,
                    })
                })
                .collect::<Result<_, ContractError>>()?,
        })
    }
}

impl TryFrom<ContractSignatures> for ddk_external::ContractSignatures {
    type Error = ContractError;

    fn try_from(signatures: ContractSignatures) -> Result<Self, ContractError> {
        Ok(Self::new(
            bitcoin::ecdsa::Signature::sighash_all(signatures.refund_signature.decode()?),
            signatures
                .cet_adaptor_signatures
                .iter()
                .map(AdaptorSignature::decode)
                .collect::<Result<_, _>>()?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::tests::{
        attestation_ref, finalize_sign, numeric_attestation_ref, numeric_contract_info,
        settled_cet, sign_accept, signers, single_funded_offer, single_funded_offer_of,
        splice_fixture, wallet_signed,
    };
    use crate::contract::{
        accept_offer, compute_contract_id, validate_accept, verify_contract, AcceptOfferParams,
    };
    use crate::keys::ContractKeyProvider;
    use crate::signer::{sign_contract, ContractSigner, ContractSignerProvider};
    use crate::wire::to_array_32;
    use ddk::contract as ddk_contract;
    use secp256k1_zkp::{Secp256k1, SecretKey};
    use std::sync::Arc;

    fn contract_key(keys: &ContractKeyProvider, temporary_contract_id: &[u8]) -> SecretKey {
        let temp_id = to_array_32(temporary_contract_id, "temporary_contract_id").unwrap();
        keys.inner.funding_secret_key(temp_id).unwrap()
    }

    /// Signs this party's splice halves the way a PSBT signer does: from the
    /// PSBT and the input list alone, leaving a partial signature.
    fn sign_splice(request: &FundingSigningRequest, key: &SecretKey) -> Psbt {
        let secp = Secp256k1::new();
        let mut psbt = request.psbt.decode().unwrap();
        for input in &request.splice_inputs {
            let index = input.input_index as usize;
            let fields = &psbt.inputs[index];
            let message = ddk_dlc::util::get_sig_hash_msg(
                &psbt.unsigned_tx,
                index,
                fields.witness_script.as_ref().unwrap(),
                fields.witness_utxo.as_ref().unwrap().value,
            )
            .unwrap();
            let signature =
                bitcoin::ecdsa::Signature::sighash_all(secp.sign_ecdsa_low_r(&message, key));
            psbt.inputs[index]
                .partial_sigs
                .insert(bitcoin::PublicKey::new(key.public_key(&secp)), signature);
        }
        psbt.into()
    }

    /// Accepts through the request alone, as an external signer would.
    fn externally_accepted(
        offer: &OfferMessage,
        party: ContractPartyParams,
        key: SecretKey,
    ) -> AcceptResult {
        let request = accept_request(offer.clone(), party).unwrap();
        let signatures = sign_contract(request.contract, key.into()).unwrap();
        complete_accept(
            offer.clone(),
            request.party,
            signatures,
            request.funding.psbt,
        )
        .unwrap()
    }

    /// Both parties sign externally, and the contract is the one the key-based
    /// functions build: the same contract id and refund signature, an identical
    /// funding transaction, and a CET that settles from the externally made
    /// adaptor signatures.
    #[test]
    fn an_external_signer_reproduces_the_key_based_contract() {
        let fixture = single_funded_offer();
        let offer = fixture.offer.clone();
        let acceptor_key = contract_key(&fixture.acceptor_keys, &fixture.offer_temp_id);
        let offerer_key = contract_key(&fixture.offerer_keys, &fixture.offer_temp_id);

        let request = accept_request(offer.clone(), fixture.accept_params.party.clone()).unwrap();
        assert_eq!(
            request.contract.key.funding_pubkey,
            fixture.accept_params.party.funding_pubkey
        );
        assert_eq!(
            request.contract.key.temporary_contract_id,
            fixture.offer_temp_id
        );
        assert_eq!(
            request.contract.adaptor_points.len(),
            2,
            "one per outcome of the one oracle"
        );
        assert!(request.funding.splice_inputs.is_empty());
        assert!(request.funding.wallet_inputs.is_empty());
        let accepted =
            externally_accepted(&offer, fixture.accept_params.party.clone(), acceptor_key);
        let accept = accepted.accept;
        validate_accept(offer.clone(), accept.clone()).unwrap();
        let contract_id = compute_contract_id(offer.clone(), accept.clone()).unwrap();
        assert_eq!(request.contract.key.contract_id, contract_id);
        assert_eq!(accepted.contract_id, contract_id);

        let request = sign_request(offer.clone(), accept.clone()).unwrap();
        assert_eq!(request.funding.wallet_inputs.len(), 1);
        assert_eq!(request.funding.wallet_inputs[0].input_serial_id, 100);
        let signed = complete_sign(
            offer.clone(),
            accept.clone(),
            sign_contract(request.contract, offerer_key.into()).unwrap(),
            wallet_signed(request.funding.psbt, &fixture.offerer_descriptor),
        )
        .unwrap();
        assert_eq!(signed.contract_id, contract_id);
        let sign = signed.sign;
        verify_contract(offer.clone(), accept.clone(), sign.clone()).unwrap();

        let request = finalize_request(offer.clone(), accept.clone(), sign.clone()).unwrap();
        let funding_transaction =
            complete_finalize(offer.clone(), accept.clone(), sign.clone(), request.psbt).unwrap();

        let key_sign = sign_accept(
            offer.clone(),
            accept.clone(),
            signers(
                fixture.offerer_keys.clone(),
                Some(&fixture.offerer_descriptor),
            ),
        )
        .unwrap()
        .sign;
        let key_funding_transaction = finalize_sign(
            offer.clone(),
            accept.clone(),
            key_sign.clone(),
            signers(fixture.acceptor_keys.clone(), None),
        )
        .unwrap();
        assert_eq!(funding_transaction, key_funding_transaction.into());
        let (external, internal) = (sign.decode().unwrap(), key_sign.decode().unwrap());
        assert_eq!(external.contract_id, internal.contract_id);
        assert_eq!(external.refund_signature, internal.refund_signature);

        settled_cet(offer, accept, sign, vec![attestation_ref("up")]).unwrap();
    }

    /// A numeric contract signs through the same calls as an enum one, with a
    /// CET named by every adaptor point that settles to it, and settles on the
    /// attested value.
    #[test]
    fn a_numeric_contract_signs_and_settles() {
        let fixture = single_funded_offer_of(numeric_contract_info());
        let offer = fixture.offer.clone();
        let request = accept_request(offer.clone(), fixture.accept_params.party.clone()).unwrap();
        assert!(request
            .contract
            .adaptor_points
            .iter()
            .all(|point| (point.cet_index as usize) < request.contract.cets.len()));

        let accept = accept_offer(
            offer.clone(),
            fixture.accept_params,
            signers(fixture.acceptor_keys.clone(), None),
        )
        .unwrap()
        .accept;
        let sign = sign_accept(
            offer.clone(),
            accept.clone(),
            signers(fixture.offerer_keys, Some(&fixture.offerer_descriptor)),
        )
        .unwrap()
        .sign;
        finalize_sign(
            offer.clone(),
            accept.clone(),
            sign.clone(),
            signers(fixture.acceptor_keys, None),
        )
        .unwrap();

        let settle = |value| {
            settled_cet(
                offer.clone(),
                accept.clone(),
                sign.clone(),
                vec![numeric_attestation_ref(value)],
            )
            .unwrap()
        };
        assert_eq!(settle(15).output.len(), 1, "the offerer takes everything");
        assert_eq!(settle(7).output.len(), 2, "the payout is split");
    }

    /// The peer's sign message comes from DDK, both wallets fund the contract,
    /// and completion attaches the accepting wallet's witness at its serial id,
    /// for a native and a wrapped SegWit coin.
    #[test]
    fn finalization_accepts_wallet_psbts_and_rejects_invalid_ones() {
        use bitcoin::bip32::{DerivationPath, Xpriv};
        use bitcoin::Network;
        use std::str::FromStr;

        for wrapped in [false, true] {
            let fixture = single_funded_offer();
            let mut offer = fixture.offer.decode().unwrap();
            offer.offer_collateral = Amount::from_sat(50_000);
            let wallet = Xpriv::new_master(Network::Regtest, &[8; 64]).unwrap();
            let wallet_key = wallet
                .derive_priv(&Secp256k1::new(), &DerivationPath::from_str("0/0").unwrap())
                .unwrap()
                .to_priv()
                .public_key(&Secp256k1::new());
            let program = ScriptBuf::new_p2wpkh(&wallet_key.wpubkey_hash().unwrap());
            let mut previous: bitcoin::Transaction =
                bitcoin::consensus::deserialize(&offer.funding_inputs[0].prev_tx).unwrap();
            previous.output[0].script_pubkey = if wrapped {
                program.to_p2sh()
            } else {
                program.clone()
            };
            let input = ddk_contract::funding_input(
                &previous,
                0,
                Some(50),
                u32::MAX,
                108,
                if wrapped { program } else { ScriptBuf::new() },
            )
            .unwrap();
            let mut params = fixture.accept_params;
            params.party.funding_inputs = vec![input.into()];
            let accepted = accept_offer(
                offer.clone().into(),
                params,
                signers(fixture.acceptor_keys, None),
            )
            .unwrap();
            let accept = accepted.accept.decode().unwrap();
            // Produce the peer's message through DDK, independently of the FFI.
            let sign = ddk_contract::sign_accept(
                &offer,
                &accept,
                &contract_key(&fixture.offerer_keys, &offer.temporary_contract_id),
                &wallet_signed(accepted.funding_psbt.clone(), &fixture.offerer_descriptor)
                    .decode()
                    .unwrap(),
            )
            .unwrap()
            .sign;
            let descriptor = if wrapped {
                format!("sh(wpkh({wallet}/0/*))")
            } else {
                format!("wpkh({wallet}/0/*)")
            };
            let psbt = wallet_signed(accepted.funding_psbt, &descriptor)
                .decode()
                .unwrap();
            let finalize = |psbt: bitcoin::Psbt| {
                complete_finalize(
                    offer.clone().into(),
                    accept.clone().into(),
                    sign.clone().into(),
                    psbt.into(),
                )
            };
            let expected = ddk_contract::finalize_sign(&offer, &accept, &sign, &psbt).unwrap();
            assert_eq!(
                finalize(psbt.clone()).unwrap(),
                expected.into(),
                "wrapped SegWit: {wrapped}"
            );
            let mut mutated = psbt.clone();
            mutated.unsigned_tx.output[0].value += Amount::from_sat(1);
            assert!(matches!(
                finalize(mutated),
                Err(ContractError::PsbtMismatch { .. })
            ));
            let mut missing = psbt;
            missing.inputs[0].final_script_witness = None;
            assert!(matches!(
                finalize(missing),
                Err(ContractError::MissingFinalizedInput { input_index: 0 })
            ));
        }
    }

    /// The offering party's coin can be wrapped SegWit too: its PSBT carries an
    /// empty scriptSig, which must not read as a different transaction.
    #[test]
    fn a_wrapped_segwit_coin_funds_the_offer() {
        use bitcoin::bip32::{DerivationPath, Xpriv};
        use std::str::FromStr;
        let fixture = single_funded_offer();
        let mut offer = fixture.offer.decode().unwrap();
        let wallet = Xpriv::new_master(bitcoin::Network::Regtest, &[8; 64]).unwrap();
        let program = ScriptBuf::new_p2wpkh(
            &wallet
                .derive_priv(&Secp256k1::new(), &DerivationPath::from_str("0/0").unwrap())
                .unwrap()
                .to_priv()
                .public_key(&Secp256k1::new())
                .wpubkey_hash()
                .unwrap(),
        );
        let mut previous: bitcoin::Transaction =
            bitcoin::consensus::deserialize(&offer.funding_inputs[0].prev_tx).unwrap();
        previous.output[0].script_pubkey = program.to_p2sh();
        offer.funding_inputs =
            vec![
                ddk_contract::funding_input(&previous, 0, Some(100), u32::MAX, 108, program)
                    .unwrap(),
            ];
        let offer = OfferMessage::from(offer);
        let accept = accept_offer(
            offer.clone(),
            fixture.accept_params,
            signers(fixture.acceptor_keys.clone(), None),
        )
        .unwrap()
        .accept;
        let descriptor = format!("sh(wpkh({wallet}/0/*))");
        let sign = sign_accept(
            offer.clone(),
            accept.clone(),
            signers(fixture.offerer_keys, Some(&descriptor)),
        )
        .unwrap()
        .sign;
        finalize_sign(offer, accept, sign, signers(fixture.acceptor_keys, None)).unwrap();
    }

    /// A splice signed externally by both parties, each leaving its half of the
    /// previous contract's 2-of-2 on the funding PSBT, is the funding
    /// transaction the key-based path builds. Signing the accepting half at
    /// accept or at finalize makes no difference.
    #[test]
    fn an_external_signer_reproduces_the_key_based_splice() {
        let splice = splice_fixture();
        let (offer, params) = (splice.offer_b.clone(), splice.accept_params_b.clone());
        let temp_id = offer.decode().unwrap().temporary_contract_id;
        let offerer_key = contract_key(&splice.offerer_keys, &temp_id);
        let acceptor_key = contract_key(&splice.acceptor_keys, &temp_id);
        let offerer_prior = contract_key(&splice.offerer_keys, &splice.prior_temp_id);
        let acceptor_prior = contract_key(&splice.acceptor_keys, &splice.prior_temp_id);

        let request = accept_request(offer.clone(), params.party).unwrap();
        let [input] = request.funding.splice_inputs.as_slice() else {
            panic!("one splice input");
        };
        assert_eq!(input.input_index, 0);
        assert_eq!(input.key.temporary_contract_id, splice.prior_temp_id);
        assert_eq!(input.key.contract_id, splice.prior_contract_id);
        let signatures = sign_contract(request.contract, acceptor_key.into()).unwrap();
        let signed_at_accept = complete_accept(
            offer.clone(),
            request.party,
            signatures,
            sign_splice(&request.funding, &acceptor_prior),
        )
        .unwrap();
        let accept = signed_at_accept.accept;
        assert_eq!(accept, splice.accept_b);

        let request = sign_request(offer.clone(), accept.clone()).unwrap();
        let sign = complete_sign(
            offer.clone(),
            accept.clone(),
            sign_contract(request.contract, offerer_key.into()).unwrap(),
            sign_splice(&request.funding, &offerer_prior),
        )
        .unwrap()
        .sign;

        let request = finalize_request(offer.clone(), accept.clone(), sign.clone()).unwrap();
        let signed_at_finalize = sign_splice(&request, &acceptor_prior);
        let key_sign = sign_accept(
            offer.clone(),
            accept.clone(),
            signers(splice.offerer_keys, None),
        )
        .unwrap()
        .sign;
        let expected = finalize_sign(
            offer.clone(),
            accept.clone(),
            key_sign,
            signers(splice.acceptor_keys, None),
        )
        .unwrap();
        for psbt in [signed_at_accept.funding_psbt, signed_at_finalize] {
            assert_eq!(
                complete_finalize(offer.clone(), accept.clone(), sign.clone(), psbt)
                    .unwrap()
                    .decode()
                    .unwrap(),
                expected
            );
        }
    }

    /// Every returned signature is checked before anything is built from it.
    #[test]
    fn signatures_from_the_wrong_key_are_rejected() {
        let fixture = single_funded_offer();
        let stranger = SecretKey::from_slice(&[7; 32]).unwrap();
        let request = accept_request(fixture.offer.clone(), fixture.accept_params.party).unwrap();
        let result = complete_accept(
            fixture.offer,
            request.party,
            sign_contract(request.contract, stranger.into()).unwrap(),
            request.funding.psbt,
        );
        assert!(matches!(
            result,
            Err(ContractError::InvalidSignature { .. })
        ));

        // A splice half made by another key, filed under the right one.
        let splice = splice_fixture();
        let offerer_key = contract_key(
            &splice.offerer_keys,
            &splice.offer_b.decode().unwrap().temporary_contract_id,
        );
        let request = sign_request(splice.offer_b.clone(), splice.accept_b.clone()).unwrap();
        let mut psbt = sign_splice(&request.funding, &stranger).decode().unwrap();
        let (_, signature) = psbt.inputs[0].partial_sigs.pop_first().unwrap();
        psbt.inputs[0].partial_sigs.insert(
            bitcoin::PublicKey::new(
                request.funding.splice_inputs[0]
                    .key
                    .funding_pubkey
                    .decode()
                    .unwrap(),
            ),
            signature,
        );
        let result = complete_sign(
            splice.offer_b,
            splice.accept_b,
            sign_contract(request.contract, offerer_key.into()).unwrap(),
            psbt.into(),
        );
        assert!(matches!(
            result,
            Err(ContractError::InvalidSignature { .. })
        ));
    }

    #[test]
    fn invalid_peer_sign_never_reaches_the_accepting_signer() {
        struct MustNotSign;
        impl ContractSignerProvider for MustNotSign {
            fn get_signer(
                &self,
                _: ContractKeyRequest,
            ) -> Result<Arc<dyn ContractSigner>, ContractError> {
                panic!("an invalid peer message must be rejected before key lookup")
            }
        }
        let splice = splice_fixture();
        let valid = sign_accept(
            splice.offer_b.clone(),
            splice.accept_b.clone(),
            signers(splice.offerer_keys, None),
        )
        .unwrap()
        .sign;
        let valid = valid.decode().unwrap();
        let mut wrong_id = valid.clone();
        wrong_id.contract_id[0] ^= 1;
        let mut wrong_half = valid;
        wrong_half.funding_signatures.funding_signatures[0].witness_elements[0].witness = vec![0];
        for invalid in [wrong_id, wrong_half].map(SignMessage::from) {
            let request = finalize_request(
                splice.offer_b.clone(),
                splice.accept_b.clone(),
                invalid.clone(),
            );
            assert!(matches!(request, Err(ContractError::InvalidSign { .. })));
            let result = finalize_sign(
                splice.offer_b.clone(),
                splice.accept_b.clone(),
                invalid,
                signers(Arc::new(MustNotSign), None),
            );
            assert!(matches!(result, Err(ContractError::InvalidSign { .. })));
        }
    }

    /// Omitted serial ids are drawn once, by the request. Completing with the
    /// party it returned builds the contract that was signed; completing with
    /// the party it was given, whose ids would be drawn again, is refused.
    #[test]
    fn an_accept_completes_from_the_party_its_request_returned() {
        let fixture = single_funded_offer();
        let AcceptOfferParams { mut party, .. } = fixture.accept_params;
        party.change_serial_id = None;
        party.payout_serial_id = None;
        let key = contract_key(&fixture.acceptor_keys, &fixture.offer_temp_id);
        let request = accept_request(fixture.offer.clone(), party.clone()).unwrap();
        let signatures = sign_contract(request.contract, key.into()).unwrap();

        let incomplete = complete_accept(
            fixture.offer.clone(),
            party,
            signatures.clone(),
            request.funding.psbt.clone(),
        );
        assert!(matches!(
            incomplete,
            Err(ContractError::InvalidArgument { .. })
        ));

        let accepted = complete_accept(
            fixture.offer.clone(),
            request.party.clone(),
            signatures,
            request.funding.psbt.clone(),
        )
        .unwrap();
        let accept = accepted.accept.decode().unwrap();
        assert_eq!(
            Some(accept.payout_serial_id),
            request.party.payout_serial_id
        );
        assert_eq!(
            Some(accept.change_serial_id),
            request.party.change_serial_id
        );
        assert_eq!(request.funding.psbt, accepted.funding_psbt);
        validate_accept(fixture.offer, accepted.accept).unwrap();
    }
}
