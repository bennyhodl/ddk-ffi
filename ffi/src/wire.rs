//! How Rust types cross into JavaScript.
//!
//! An exported function takes and returns the types here; how each one is
//! encoded, and what JavaScript calls it, is decided here and nowhere else.
//! `ffi/uniffi.toml` maps [`Psbt`] and [`Transaction`] onto bitcoinjs-lib's
//! classes. The rest arrive as their plain encodings: messages, scripts, keys
//! and signatures as `Uint8Array`, amounts as `bigint`, txids as the hex string
//! `Transaction.getId()` returns.
//!
//! A value crosses encoded and is decoded by the function that uses it, so bad
//! input fails with a [`ContractError`]. Decoding while uniffi converts the
//! arguments would do so only on native targets: on wasm, uniffi reports a
//! failed conversion as a panic.

use crate::error::ContractError;
use bitcoin::consensus::encode;
use bitcoin::{Amount, Network, ScriptBuf};
use ddk::ddk_manager::contract::cet_records::cet_records;
use lightning::util::ser::{Readable, Writeable};
use std::str::FromStr;

// Every value of these is valid, so they cross as themselves.
uniffi::custom_type!(Amount, u64, {
    remote,
    lower: |amount| amount.to_sat(),
    try_lift: |sats| Ok(Amount::from_sat(sats)),
});
uniffi::custom_type!(ScriptBuf, Vec<u8>, {
    remote,
    lower: |script| script.into_bytes(),
    try_lift: |bytes| Ok(ScriptBuf::from_bytes(bytes)),
});

/// Declares a type that crosses as `$repr` and holds an encoded `$rust`.
macro_rules! encoded {
    ($(#[$attribute:meta])* $name:ident($repr:ty) = $rust:ty, $encode:expr, $decode:expr) => {
        $(#[$attribute])*
        #[derive(Clone, PartialEq, Eq)]
        pub struct $name($repr);

        uniffi::custom_newtype!($name, $repr);

        impl $name {
            pub(crate) fn decode(&self) -> Result<$rust, ContractError> {
                let decode: fn(&$repr) -> Result<$rust, ContractError> = $decode;
                decode(&self.0)
            }
        }

        impl From<$rust> for $name {
            fn from(value: $rust) -> Self {
                let encode: fn($rust) -> $repr = $encode;
                Self(encode(value))
            }
        }
    };
}

encoded! {
    /// A BIP-174 PSBT, in base64.
    #[derive(Debug)]
    Psbt(String) = bitcoin::Psbt,
    |psbt| psbt.to_string(),
    |base64| bitcoin::Psbt::from_str(base64).map_err(|e| undecodable("PSBT", e))
}
encoded! {
    /// A transaction, in hex.
    #[derive(Debug)]
    Transaction(String) = bitcoin::Transaction,
    |transaction| encode::serialize_hex(&transaction),
    |hex| encode::deserialize_hex(hex).map_err(|e| undecodable("transaction", e))
}
encoded! {
    #[derive(Debug)]
    Txid(String) = bitcoin::Txid,
    |txid| txid.to_string(),
    |hex| bitcoin::Txid::from_str(hex).map_err(|e| undecodable("txid", e))
}
encoded! {
    /// The offer message of a contract.
    #[derive(Debug)]
    OfferMessage(Vec<u8>) = ddk_messages::OfferDlc,
    |offer| offer.encode(),
    |bytes| decode_offer(bytes)
}
encoded! {
    /// The accept message of a contract.
    #[derive(Debug)]
    AcceptMessage(Vec<u8>) = ddk_messages::AcceptDlc,
    |accept| accept.encode(),
    |bytes| read(bytes, "accept")
}
encoded! {
    /// The sign message of a contract.
    #[derive(Debug)]
    SignMessage(Vec<u8>) = ddk_messages::SignDlc,
    |sign| sign.encode(),
    |bytes| read(bytes, "sign")
}
encoded! {
    /// A contract's payouts and oracles, as an offer carries them.
    #[derive(Debug)]
    ContractInfo(Vec<u8>) = ddk_messages::contract_msgs::ContractInfo,
    |info| info.encode(),
    |bytes| read(bytes, "contract info")
}
encoded! {
    /// A coin funding a contract, as an offer or accept carries it.
    #[derive(Debug)]
    FundingInput(Vec<u8>) = ddk_messages::FundingInput,
    |input| input.encode(),
    |bytes| read(bytes, "funding input")
}
encoded! {
    /// An oracle's attestation to an outcome.
    #[derive(Debug)]
    OracleAttestation(Vec<u8>) = ddk_messages::oracle_msgs::OracleAttestation,
    |attestation| attestation.encode(),
    |bytes| read(bytes, "oracle attestation")
}
encoded! {
    /// A 33-byte compressed public key.
    #[derive(Debug)]
    PublicKey(Vec<u8>) = secp256k1_zkp::PublicKey,
    |key| key.serialize().to_vec(),
    |bytes| secp256k1_zkp::PublicKey::from_slice(bytes).map_err(|e| bad_key("public key", e))
}
encoded! {
    /// A 32-byte secret key.
    SecretKey(Vec<u8>) = secp256k1_zkp::SecretKey,
    |key| key.secret_bytes().to_vec(),
    |bytes| secp256k1_zkp::SecretKey::from_slice(bytes).map_err(|e| bad_key("secret key", e))
}
encoded! {
    /// A 64-byte compact (R‖S) ECDSA signature, without a sighash byte: what
    /// `ECPair.sign` returns.
    #[derive(Debug)]
    Signature(Vec<u8>) = secp256k1_zkp::ecdsa::Signature,
    |signature| signature.serialize_compact().to_vec(),
    |bytes| secp256k1_zkp::ecdsa::Signature::from_compact(bytes)
        .map_err(|e| bad_signature("signature", e))
}
encoded! {
    /// A 162-byte ECDSA adaptor signature: the encrypted signature followed by
    /// its DLEQ proof.
    #[derive(Debug)]
    AdaptorSignature(Vec<u8>) = secp256k1_zkp::EcdsaAdaptorSignature,
    |signature| signature.as_ref().to_vec(),
    |bytes| secp256k1_zkp::EcdsaAdaptorSignature::from_slice(bytes)
        .map_err(|e| bad_signature("adaptor signature", e))
}

/// Decodes an offer, refusing one that changes the contract's CETs.
///
/// DDK applies the payout records on an offer to every contract it builds from
/// it, and one can pay an outcome to a third party in the accepting party's
/// place. This library has no way to show a caller that, so such an offer does
/// not get in.
fn decode_offer(bytes: &[u8]) -> Result<ddk_messages::OfferDlc, ContractError> {
    let offer: ddk_messages::OfferDlc = read(bytes, "offer")?;
    let records = cet_records(&offer.tlvs).map_err(|e| ContractError::InvalidOffer {
        message: e.to_string(),
    })?;
    if records.is_empty() {
        Ok(offer)
    } else {
        Err(ContractError::Unsupported {
            message: "the offer carries a record that redirects its payouts".to_string(),
        })
    }
}

fn read<T: Readable>(bytes: &[u8], what: &str) -> Result<T, ContractError> {
    T::read(&mut lightning::io::Cursor::new(bytes)).map_err(|e| ContractError::Serialization {
        message: format!("failed to decode {what}: {e:?}"),
    })
}

fn undecodable(what: &str, error: impl std::fmt::Display) -> ContractError {
    ContractError::Serialization {
        message: format!("failed to decode {what}: {error}"),
    }
}

fn bad_key(what: &str, error: impl std::fmt::Display) -> ContractError {
    ContractError::Key {
        message: format!("invalid {what}: {error}"),
    }
}

fn bad_signature(what: &str, error: impl std::fmt::Display) -> ContractError {
    ContractError::InvalidSignature {
        message: format!("invalid {what}: {error}"),
    }
}

/// Parses a network string (`bitcoin` / `testnet` / `signet` / `regtest`).
pub(crate) fn parse_network(network: &str) -> Result<Network, ContractError> {
    Network::from_str(network).map_err(|_| ContractError::InvalidNetwork {
        message: network.to_string(),
    })
}

/// Converts a byte vector to a fixed 32-byte array, erroring on length mismatch.
pub(crate) fn to_array_32(bytes: &[u8], field: &str) -> Result<[u8; 32], ContractError> {
    bytes.try_into().map_err(|_| ContractError::InvalidLength {
        field: field.to_string(),
        expected: 32,
        actual: bytes.len() as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::tests::single_funded_offer;
    use ddk_messages::{OverrideOutcome, PayoutScriptOverride, PayoutScriptOverrides};

    /// DDK would build this offer's CETs paying a third party in the accepting
    /// party's place, and nothing in this API would tell the caller.
    #[test]
    fn an_offer_that_redirects_payouts_is_refused() {
        let mut offer = single_funded_offer().offer.decode().unwrap();

        offer.tlvs.set(&PayoutScriptOverrides {
            overrides: vec![PayoutScriptOverride {
                outcome: OverrideOutcome::Enum {
                    outcome: "down".to_string(),
                },
                script_pubkey: offer.payout_spk.clone(),
            }],
        });
        assert!(matches!(
            OfferMessage::from(offer).decode(),
            Err(ContractError::Unsupported { .. })
        ));
    }
}
