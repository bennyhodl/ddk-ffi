//! Key derivation: the contract key provider and the BIP39/BIP32 helpers.

use crate::error::ContractError;
use crate::signer::{ContractKeyRequest, ContractSigner, ContractSignerProvider, PrivateKeySigner};
use crate::wire::{self, parse_network, to_array_32};
use bip39::{Language, Mnemonic};
use bitcoin::bip32::{IntoDerivationPath, Xpriv, Xpub};
use secp256k1_zkp::Secp256k1;
use std::sync::Arc;

/// Deterministically derives DLC contract funding keys from a master extended
/// private key. Secret keys never leave this object.
///
/// Nothing is stored: both parties derive their key from the offer's temporary
/// id, so a provider built from the same seed in any process can sign.
#[derive(uniffi::Object)]
pub struct ContractKeyProvider {
    pub(crate) inner: ddk::contract::ContractKeyProvider,
}

#[uniffi::export]
impl ContractKeyProvider {
    /// Builds a provider from a BIP39 mnemonic (with optional passphrase).
    #[uniffi::constructor]
    pub fn from_mnemonic(
        mnemonic: String,
        passphrase: Option<String>,
        network: String,
    ) -> Result<Arc<Self>, ContractError> {
        let inner = ddk::contract::ContractKeyProvider::from_mnemonic(
            &mnemonic,
            passphrase.as_deref(),
            parse_network(&network)?,
        )?;
        Ok(Arc::new(Self { inner }))
    }

    /// Builds a provider from a raw seed (for example the 64 bytes produced by
    /// `convert_mnemonic_to_seed`).
    #[uniffi::constructor]
    pub fn from_seed(seed: Vec<u8>, network: String) -> Result<Arc<Self>, ContractError> {
        let inner = ddk::contract::ContractKeyProvider::from_seed(&seed, parse_network(&network)?)?;
        Ok(Arc::new(Self { inner }))
    }

    /// Builds a provider from a 78-byte encoded master extended private key
    /// (the encoding produced by `create_extkey_from_seed`).
    #[uniffi::constructor]
    pub fn from_xprv(xprv: Vec<u8>) -> Result<Arc<Self>, ContractError> {
        let xprv = Xpriv::decode(&xprv).map_err(bip32_error)?;
        Ok(Arc::new(Self {
            inner: ddk::contract::ContractKeyProvider::from_xprv(xprv),
        }))
    }

    /// Builds a provider from an output descriptor that carries an extended
    /// private key (e.g. `wpkh(xprv.../84h/1h/0h/0/*)`). Watch-only descriptors
    /// are rejected; the descriptor's own path/wildcard is not applied to
    /// contract-key derivation.
    #[uniffi::constructor]
    pub fn from_descriptor(descriptor: String) -> Result<Arc<Self>, ContractError> {
        let inner = ddk::contract::ContractKeyProvider::from_descriptor(&descriptor)?;
        Ok(Arc::new(Self { inner }))
    }

    /// The 33-byte compressed funding public key for a contract, from the
    /// offer's 32-byte temporary id. The offering party chooses that id and
    /// publishes this key in the offer; the accepting party reads the id from
    /// the offer (`offer_temporary_contract_id`) and publishes this key in the
    /// accept.
    pub fn funding_pubkey(
        &self,
        temporary_contract_id: Vec<u8>,
    ) -> Result<wire::PublicKey, ContractError> {
        let temp_id = to_array_32(&temporary_contract_id, "temporary_contract_id")?;
        Ok(self.inner.funding_pubkey(temp_id)?.into())
    }

    /// Derive the key a request names: from its temporary contract id, under
    /// the current scheme or the legacy one, whichever reproduces the
    /// published funding public key.
    pub fn get_signer(
        &self,
        key: ContractKeyRequest,
    ) -> Result<Arc<dyn ContractSigner>, ContractError> {
        let temp_id = to_array_32(&key.temporary_contract_id, "temporary_contract_id")?;
        let secret = self
            .inner
            .funding_secret_key_for_pubkey(temp_id, &key.funding_pubkey.decode()?)?;
        Ok(Arc::new(PrivateKeySigner { secret }))
    }
}

impl ContractSignerProvider for ContractKeyProvider {
    fn get_signer(
        &self,
        key: ContractKeyRequest,
    ) -> Result<Arc<dyn ContractSigner>, ContractError> {
        self.get_signer(key)
    }
}

/// The 64-byte BIP39 seed of an English mnemonic.
#[uniffi::export]
pub fn convert_mnemonic_to_seed(
    mnemonic: String,
    passphrase: Option<String>,
) -> Result<Vec<u8>, ContractError> {
    let mnemonic = Mnemonic::parse_in_normalized(Language::English, &mnemonic).map_err(|e| {
        ContractError::Key {
            message: format!("invalid mnemonic: {e}"),
        }
    })?;
    Ok(mnemonic.to_seed(passphrase.unwrap_or_default()).to_vec())
}

/// The 78-byte encoded master extended private key of a 64-byte seed.
#[uniffi::export]
pub fn create_extkey_from_seed(seed: Vec<u8>, network: String) -> Result<Vec<u8>, ContractError> {
    if seed.len() != 64 {
        return Err(ContractError::InvalidLength {
            field: "seed".to_string(),
            expected: 64,
            actual: seed.len() as u32,
        });
    }
    let xpriv = Xpriv::new_master(parse_network(&network)?, &seed).map_err(bip32_error)?;
    Ok(xpriv.encode().to_vec())
}

/// Derives a child extended private key. Both keys are 78-byte encoded.
#[uniffi::export]
pub fn create_extkey_from_parent_path(
    extkey: Vec<u8>,
    path: String,
) -> Result<Vec<u8>, ContractError> {
    let path = path.into_derivation_path().map_err(bip32_error)?;
    let child = Xpriv::decode(&extkey)
        .and_then(|xpriv| xpriv.derive_priv(&Secp256k1::new(), &path))
        .map_err(bip32_error)?;
    Ok(child.encode().to_vec())
}

/// The 33-byte compressed public key of a 78-byte encoded extended key,
/// private or public.
#[uniffi::export]
pub fn get_pubkey_from_extkey(
    extkey: Vec<u8>,
    network: String,
) -> Result<wire::PublicKey, ContractError> {
    parse_network(&network)?;
    let xpub = match Xpriv::decode(&extkey) {
        Ok(xpriv) => Xpub::from_priv(&Secp256k1::new(), &xpriv),
        Err(_) => Xpub::decode(&extkey).map_err(bip32_error)?,
    };
    Ok(xpub.public_key.into())
}

/// The extended public key of an extended private key. Both are 78-byte encoded.
#[uniffi::export]
pub fn get_xpub_from_xpriv(xpriv: Vec<u8>, network: String) -> Result<Vec<u8>, ContractError> {
    parse_network(&network)?;
    let xpriv = Xpriv::decode(&xpriv).map_err(bip32_error)?;
    Ok(Xpub::from_priv(&Secp256k1::new(), &xpriv).encode().to_vec())
}

fn bip32_error(error: impl std::fmt::Display) -> ContractError {
    ContractError::Bip32 {
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::bip32::DerivationPath;
    use bitcoin::Network;
    use std::str::FromStr;

    /// The helpers agree with rust-bitcoin from the mnemonic to the public key.
    #[test]
    fn derivation_matches_rust_bitcoin() {
        let mnemonic = Mnemonic::generate(24).unwrap();
        let secp = Secp256k1::new();
        let path = "84'/0'/0'/0/1";
        let master = Xpriv::new_master(Network::Bitcoin, &mnemonic.to_seed_normalized("")).unwrap();
        let expected = master
            .derive_priv(&secp, &DerivationPath::from_str(path).unwrap())
            .unwrap();
        let expected_public = Xpub::from_priv(&secp, &expected);

        let network = "bitcoin".to_string();
        let seed = convert_mnemonic_to_seed(mnemonic.to_string(), None).unwrap();
        let extkey = create_extkey_from_seed(seed, network.clone()).unwrap();
        assert_eq!(extkey, master.encode());
        let child = create_extkey_from_parent_path(extkey, path.to_string()).unwrap();
        assert_eq!(child, expected.encode());
        let xpub = get_xpub_from_xpriv(child.clone(), network.clone()).unwrap();
        assert_eq!(xpub, expected_public.encode());
        for key in [child, xpub] {
            assert_eq!(
                get_pubkey_from_extkey(key, network.clone()).unwrap(),
                expected_public.public_key.into()
            );
        }
    }

    #[test]
    fn malformed_keys_are_errors() {
        let network = || "bitcoin".to_string();
        assert!(convert_mnemonic_to_seed("not a mnemonic".to_string(), None).is_err());
        assert!(create_extkey_from_seed(vec![1; 63], network()).is_err());
        assert!(create_extkey_from_parent_path(vec![1; 78], "0/0".to_string()).is_err());
        assert!(get_pubkey_from_extkey(vec![1; 20], network()).is_err());
        assert!(get_xpub_from_xpriv(vec![1; 78], network()).is_err());
        let extkey = create_extkey_from_seed(vec![1; 64], network()).unwrap();
        assert!(create_extkey_from_parent_path(extkey, "x/y".to_string()).is_err());
    }
}
