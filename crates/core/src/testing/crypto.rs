//! The rustls process-default `CryptoProvider` for every test binary that can build an HTTP client.
//!
//! reqwest 0.13 is built with `rustls-no-provider` and panics in `Client::new()`
//! until a process-default provider is installed. Production installs ring in
//! `commands::run`, which test binaries never reach, so each test crate invokes
//! [`crate::install_test_crypto!`] to register a pre-`main` initializer.

#[doc(hidden)]
pub use ctor;

#[doc(hidden)]
pub fn install_default_provider() {
    drop(rustls::crypto::ring::default_provider().install_default());
}

/// Registers a pre-`main` constructor that installs the `ring` rustls
/// `CryptoProvider` as the process default for this test binary.
#[macro_export]
macro_rules! install_test_crypto {
    () => {
        $crate::testing::crypto::ctor::declarative::ctor! {
            #[ctor(unsafe)]
            fn __residuum_install_rustls_provider() {
                $crate::testing::crypto::install_default_provider();
            }
        }
    };
}
