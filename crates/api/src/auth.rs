//! The identity check lives in [`invariant_auth`]; the protocols beside this crate reach it here.

pub use invariant_auth::{Account, Auth, Identity, Issued, OAuthClient, SESSION, Scope, TokenKind, TokenRecord, TokenResponse, hash, now, on_this_machine};
