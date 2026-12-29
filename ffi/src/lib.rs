//! DDK for JavaScript: the bindings behind `@bennyblader/ddk` and
//! `@bennyblader/ddk-rn`.
//!
//! - [`contract`]: create, accept, sign and finalize a contract, and check and
//!   read its messages.
//! - [`external`]: the same steps when the keys are somewhere else.
//! - [`settlement`]: close a contract, from its messages alone.
//! - [`primitives`]: adaptor points, adaptor signatures and transactions on
//!   their own.
//! - [`signer`] and [`keys`]: what a party signs with.
//! - [`wire`]: how each type crosses into JavaScript.

// Supplies the allocator and panic hook ubrn's wasm2 player calls. Nothing
// references it by name, so without this the linker drops its exports.
#[cfg(target_arch = "wasm32")]
extern crate uniffi_runtime_wasm as _;

pub mod contract;
pub mod error;
pub mod external;
pub mod keys;
pub mod primitives;
pub mod settlement;
pub mod signer;
pub mod wire;

uniffi::setup_scaffolding!();

#[uniffi::export]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
