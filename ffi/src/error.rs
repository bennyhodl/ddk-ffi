//! The one error type every exported function returns.

use ddk::contract::ContractError as DdkError;

/// Why a call failed. Every variant that has more to say than its name carries
/// it in its fields.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi::export(Display)]
pub enum ContractError {
    #[error("invalid offer: {message}")]
    InvalidOffer { message: String },
    #[error("invalid accept: {message}")]
    InvalidAccept { message: String },
    #[error("invalid sign: {message}")]
    InvalidSign { message: String },
    #[error("invalid funding input: {message}")]
    InvalidFundingInput { message: String },
    /// A signature a signer returned is malformed, by the wrong key, over the
    /// wrong transaction, or missing.
    #[error("invalid signature: {message}")]
    InvalidSignature { message: String },
    #[error("PSBT mismatch: {message}")]
    PsbtMismatch { message: String },
    #[error("PSBT input {input_index} is not signed")]
    MissingFinalizedInput { input_index: u32 },
    #[error("PSBT input {input_index} has an unsupported script type")]
    UnsupportedScriptType { input_index: u32 },
    /// A funding witness spends a script type that cannot be verified. P2WPKH,
    /// P2SH-P2WPKH and Taproot key-path spends can.
    #[error("the witness of funding input {input_serial_id} spends a script type that cannot be verified")]
    UnverifiableFundingWitness { input_serial_id: u64 },
    /// A funding witness is longer than its input declared, so it would pay
    /// less than the agreed fee rate.
    #[error("the witness of funding input {input_serial_id} is {witness_len} bytes, over its declared maximum of {max_witness_len}")]
    FundingWitnessTooLong {
        input_serial_id: u64,
        witness_len: u64,
        max_witness_len: u64,
    },
    #[error("invalid attestation: {message}")]
    InvalidAttestation { message: String },
    #[error("no contract outcome matches the given attestations")]
    NoMatchingOutcome,
    #[error("descriptor error: {message}")]
    Descriptor { message: String },
    #[error("wallet error: {message}")]
    Wallet { message: String },
    #[error("BIP32 error: {message}")]
    Bip32 { message: String },
    #[error("DLC error: {message}")]
    Dlc { message: String },
    #[error("key error: {message}")]
    Key { message: String },
    /// A message, transaction or PSBT could not be decoded.
    #[error("serialization error: {message}")]
    Serialization { message: String },
    /// The network string was not one of bitcoin/testnet/signet/regtest.
    #[error("invalid network: {message}")]
    InvalidNetwork { message: String },
    /// A byte argument had the wrong length (e.g. a 32-byte id).
    #[error("invalid length for {field}: expected {expected}, got {actual}")]
    InvalidLength {
        field: String,
        expected: u32,
        actual: u32,
    },
    #[error("invalid argument: {message}")]
    InvalidArgument { message: String },
    /// The message asks for something this library does not do.
    #[error("unsupported: {message}")]
    Unsupported { message: String },
}

impl From<DdkError> for ContractError {
    fn from(error: DdkError) -> Self {
        match error {
            DdkError::InvalidOffer(message) => Self::InvalidOffer { message },
            DdkError::InvalidAccept(message) => Self::InvalidAccept { message },
            DdkError::InvalidSign(message) => Self::InvalidSign { message },
            DdkError::InvalidFundingInput(message) => Self::InvalidFundingInput { message },
            DdkError::InvalidSignature(message) => Self::InvalidSignature { message },
            DdkError::PsbtMismatch(message) => Self::PsbtMismatch { message },
            DdkError::MissingFinalizedInput { input_index } => Self::MissingFinalizedInput {
                input_index: input_index as u32,
            },
            DdkError::UnsupportedScriptType { input_index } => Self::UnsupportedScriptType {
                input_index: input_index as u32,
            },
            DdkError::UnverifiableFundingWitness { input_serial_id } => {
                Self::UnverifiableFundingWitness { input_serial_id }
            }
            DdkError::FundingWitnessTooLong {
                input_serial_id,
                witness_len,
                max_witness_len,
            } => Self::FundingWitnessTooLong {
                input_serial_id,
                witness_len: witness_len as u64,
                max_witness_len: max_witness_len as u64,
            },
            DdkError::InvalidAttestation(message) => Self::InvalidAttestation { message },
            DdkError::NoMatchingOutcome => Self::NoMatchingOutcome,
            DdkError::Descriptor(message) => Self::Descriptor { message },
            DdkError::Wallet(message) => Self::Wallet { message },
            DdkError::Bip32(message) => Self::Bip32 { message },
            DdkError::Dlc(message) => Self::Dlc { message },
            DdkError::Key(message) => Self::Key { message },
        }
    }
}

impl From<ddk_dlc::Error> for ContractError {
    fn from(error: ddk_dlc::Error) -> Self {
        Self::Dlc {
            message: error.to_string(),
        }
    }
}

/// A JavaScript signer or wallet callback threw something other than a
/// `ContractError`.
impl From<uniffi::UnexpectedUniFFICallbackError> for ContractError {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Key {
            message: format!("signer callback failed: {}", error.reason),
        }
    }
}
