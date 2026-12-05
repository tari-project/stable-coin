// Copyright 2024 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

use core::fmt;
use tari_template_lib::component::ComponentManager;
use tari_template_lib::{types::Amount, types::NonFungibleId};

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    minicbor::Encode,
    minicbor::Decode,
    minicbor::CborLen,
)]
#[cbor(transparent)]
pub struct UserId(#[n(0)] u64);

impl From<u64> for UserId {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<UserId> for u64 {
    fn from(value: UserId) -> Self {
        value.0
    }
}

impl From<UserId> for NonFungibleId {
    fn from(value: UserId) -> Self {
        Self::from_u64(value.0)
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:0>20}", self.0)
    }
}

#[derive(Clone, minicbor::Encode, minicbor::Decode, minicbor::CborLen)]
pub struct UserData {
    #[n(0)]
    pub user_id: UserId,
    #[n(1)]
    pub user_account: ComponentManager,
    #[n(2)]
    pub created_at_epoch: u64,
}

#[derive(Clone, minicbor::Encode, minicbor::Decode, minicbor::CborLen)]
pub struct UserMutableData {
    #[n(0)]
    pub is_blacklisted: bool,
    #[n(1)]
    pub wrapped_exchange_limit: Amount,
}

impl UserMutableData {
    pub fn set_wrapped_exchange_limit(&mut self, limit: Amount) -> &mut Self {
        self.wrapped_exchange_limit = limit;
        self
    }
}

impl Default for UserMutableData {
    fn default() -> Self {
        Self {
            is_blacklisted: false,
            wrapped_exchange_limit: 1000u64.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn test_user_id_display_width_and_roundtrip() {
        let zero = UserId::from(0);
        let max = UserId::from(u64::MAX);
        assert_eq!(u64::from(zero), 0);
        assert_eq!(u64::from(max), u64::MAX);
        assert_eq!(zero.to_string(), "00000000000000000000");
        assert_eq!(max.to_string(), "18446744073709551615");
        assert_eq!(zero.to_string().len(), max.to_string().len());
    }
}
