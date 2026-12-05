// Copyright 2026 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

use ootle_byte_type::ToByteType;
#[path = "../src/config.rs"]
#[allow(dead_code)]
mod config;
#[path = "../src/roles.rs"]
#[allow(dead_code)]
mod roles;
#[path = "../src/user_data.rs"]
#[allow(dead_code)]
mod user_data;

use config::{FeeSpec, StableCoinConfig};
use roles::RoleConfig;
use tari_template_lib::prelude::rule;
use tari_template_lib::types::{
    Amount, ComponentAddress, Metadata, NonFungibleId, ResourceAddress,
};
use tari_template_test_tooling::TemplateTest;
use tari_template_test_tooling::crypto::{PublicKey, RistrettoPublicKey, RistrettoSecretKey};
use tari_template_test_tooling::transaction::args;
use user_data::UserId;

fn decode_user_id(raw: u64) -> UserId {
    let encoded = minicbor::to_vec(raw).expect("encode u64");
    minicbor::decode(&encoded).expect("decode UserId")
}

fn manifest_body(src: &str) -> &str {
    src.split_once("fn main() {")
        .expect("manifest must define fn main()")
        .1
        .rsplit_once('}')
        .expect("manifest fn main() must have closing brace")
        .0
}

#[test]
fn fee_spec_percentage_handles_full_u128_amount_range_without_overflow() {
    let half_max_plus_one = (Amount::MAX / 2u64) + Amount::ONE;
    assert_eq!(
        FeeSpec::Percentage(0).calculate_fee(Amount::MAX),
        Amount::ZERO
    );
    assert_eq!(
        FeeSpec::Percentage(100).calculate_fee(Amount::MAX),
        Amount::MAX
    );
    // u128::MAX is odd (2^128 - 1), so 50% has exact fractional part 0.5 and rounds half-up to 2^127.
    assert_eq!(
        FeeSpec::Percentage(50).calculate_fee(Amount::MAX),
        half_max_plus_one
    );
    assert_eq!(
        FeeSpec::Percentage(2).calculate_fee(half_max_plus_one),
        Amount::new((half_max_plus_one.to_u128() / 100) * 2 + 1)
    );
    assert_eq!(
        FeeSpec::Percentage(99).calculate_fee(Amount::MAX),
        Amount::new((u128::MAX / 100) * 99 + 54)
    );
}

#[test]
fn fee_spec_rejects_percentage_above_one_hundred_in_cbor_and_calculation() {
    for valid in [0u8, 1, 50, 100] {
        let encoded = minicbor::to_vec(FeeSpec::Percentage(valid)).expect("encode valid FeeSpec");
        let decoded: FeeSpec = minicbor::decode(&encoded).expect("decode valid FeeSpec");
        assert_eq!(decoded.to_string(), format!("{valid}%"));
    }

    for invalid in [101u8, 150, u8::MAX] {
        let raw = minicbor::to_vec((1u8, (invalid,))).expect("encode raw invalid FeeSpec");
        let err = minicbor::decode::<FeeSpec>(&raw);
        assert!(
            err.is_err(),
            "expected FeeSpec CBOR decode to reject percentage {invalid}%"
        );

        let result = std::panic::catch_unwind(|| {
            let _ = FeeSpec::Percentage(invalid).calculate_fee(Amount::from(100u64));
        });
        assert!(
            result.is_err(),
            "expected calculate_fee to reject percentage {invalid}%"
        );
    }

    // Verify StableCoinConfig CBOR round-trip and CborLen parity.
    let cfg = StableCoinConfig::default();
    let cfg_bytes = minicbor::to_vec(&cfg).expect("encode StableCoinConfig");
    assert_eq!(minicbor::len(&cfg), cfg_bytes.len());
    let decoded_cfg: StableCoinConfig =
        minicbor::decode(&cfg_bytes).expect("decode StableCoinConfig");
    assert_eq!(
        decoded_cfg
            .wrapped_exchange_fee
            .calculate_fee(Amount::from(100u64)),
        Amount::ONE
    );
}

#[test]
fn user_id_display_uses_uniform_twenty_digit_padding_and_monotonic_order() {
    let samples = [
        0u64,
        1,
        42,
        9_999_999_999_999_999_999,
        10_000_000_000_000_000_000,
        u64::MAX - 1,
        u64::MAX,
    ];

    let formatted: Vec<String> = samples
        .iter()
        .map(|&n| {
            let id = decode_user_id(n);
            assert_eq!(id, UserId::from(n));
            assert_eq!(u64::from(id), n);
            assert_eq!(NonFungibleId::from(id), NonFungibleId::from_u64(n));
            let s = id.to_string();
            assert_eq!(
                s.len(),
                20,
                "UserId({n}) formatted to length {} ({s}), expected 20",
                s.len()
            );
            s
        })
        .collect();

    for pair in formatted.windows(2) {
        assert!(
            pair[0] < pair[1],
            "expected lexicographic order {} < {}",
            pair[0],
            pair[1]
        );
    }
}

#[test]
fn create_user_and_transfer_manifest_onboards_multiple_users_and_enables_transfers() {
    let mut test = TemplateTest::my_crate();
    let (_, admin_proof, admin_key) = test.create_funded_account();
    let template = test.get_template_address("TariStableCoin");
    let view_key = RistrettoPublicKey::from_secret_key(&admin_key).to_byte_type();
    let roles = RoleConfig {
        governor: rule!(public_key(view_key)),
        minter: None,
        burner: None,
        treasurer: None,
        compliance: None,
        user_manager: None,
        pauser: None,
    };
    let mut metadata = Metadata::new();
    metadata.insert("provider_name", "StableCoin Inc.");

    let init = test.execute_expect_success(
        test.transaction()
            .call_function(
                template,
                "instantiate",
                args![
                    Amount::from(10_000_000u64),
                    "STC",
                    metadata,
                    8u8,
                    view_key,
                    true,
                    roles
                ],
            )
            .build_and_seal(&admin_key),
        vec![admin_proof.clone()],
    );

    let sc: ComponentAddress = init
        .finalize
        .result
        .any_accept()
        .unwrap()
        .up_iter()
        .find(|(id, s)| {
            id.is_component()
                && *s.substate_value().component().unwrap().template_address() == template
        })
        .map(|(id, _)| id.as_component_address().unwrap())
        .expect("instantiated TariStableCoin component");

    let indexed = test.read_only_state_store().inspect_component(sc).unwrap();
    let token_vault = indexed.get_value("$.1").unwrap().expect("token_vault");
    let user_badge_resource: ResourceAddress = indexed
        .get_value("$.2")
        .unwrap()
        .expect("user_badge_resource");
    let token_resource = *test
        .read_only_state_store()
        .get_vault(&token_vault)
        .unwrap()
        .resource_address();

    let body = manifest_body(include_str!("../manifests/create_user_and_transfer.rs"));
    let sc_str = sc.to_string();

    // User 1 has only a fresh keypair (no pre-existing Account component on-chain yet).
    let user1_secret = RistrettoSecretKey::from(101u64);
    let user1_pk = RistrettoPublicKey::from_secret_key(&user1_secret).to_byte_type();
    let user1_res = test
        .execute_and_commit_manifest(
            body,
            [
                ("sc", sc_str.parse().unwrap()),
                ("user", user1_pk.to_string().parse().unwrap()),
                ("user_id", "1u64".parse().unwrap()),
            ],
            vec![admin_proof.clone()],
        )
        .expect("manifest must onboard first user from public key");

    let user1_account = user1_res
        .finalize
        .result
        .any_accept()
        .unwrap()
        .up_iter()
        .find(|(id, _)| id.is_component() && id.as_component_address() != Some(sc))
        .and_then(|(id, _)| id.as_component_address())
        .expect("created account for user 1");

    // User 2 already has an empty Account on-chain and receives distinct user_id = 2.
    let (user2_account, _, user2_secret) = test.create_empty_account();
    let user2_pk = RistrettoPublicKey::from_secret_key(&user2_secret).to_byte_type();
    test.execute_and_commit_manifest(
        body,
        [
            ("sc", sc_str.parse().unwrap()),
            ("user", user2_pk.to_string().parse().unwrap()),
            ("user_id", "2u64".parse().unwrap()),
        ],
        vec![admin_proof],
    )
    .expect("manifest must onboard second user with distinct user_id");

    let user1_vaults = test
        .read_only_state_store()
        .get_vaults_for_account(user1_account)
        .unwrap();
    let user2_vaults = test
        .read_only_state_store()
        .get_vaults_for_account(user2_account)
        .unwrap();
    assert_eq!(
        user1_vaults.get(&token_resource).unwrap().balance(),
        Amount::from(1_000_000u64)
    );
    assert_eq!(
        user2_vaults.get(&token_resource).unwrap().balance(),
        Amount::from(1_000_000u64)
    );
    assert_eq!(
        user1_vaults.get(&user_badge_resource).unwrap().balance(),
        Amount::ONE
    );
    assert_eq!(
        user2_vaults.get(&user_badge_resource).unwrap().balance(),
        Amount::ONE
    );

    // User 1 can transfer stablecoins to User 2 (deposit hook authorizes User 2's badge).
    let user1_signer_badge =
        tari_template_lib::types::NonFungibleAddress::from_public_key(user1_pk);
    test.execute_expect_success(
        test.transaction()
            .call_method(user1_account, "withdraw", args![token_resource, 250_000u64])
            .put_last_instruction_output_on_workspace("payment")
            .call_method(user2_account, "deposit", args![Workspace("payment")])
            .build_and_seal(&user1_secret),
        vec![user1_signer_badge],
    );

    // Exercise on-chain CBOR round-tripping of both FeeSpec variants inside component state.
    let governor_badge = tari_template_lib::types::NonFungibleAddress::from_public_key(view_key);
    test.execute_expect_success(
        test.transaction()
            .call_method(sc, "set_config_transfer_fee_percentage", args![50u8])
            .call_method(sc, "set_config_transfer_fee_fixed", args![Amount::MAX])
            .call_method(sc, "set_config_transfer_fee_percentage", args![100u8])
            .build_and_seal(&admin_key),
        vec![governor_badge],
    );

    let user2_after = test
        .read_only_state_store()
        .get_vaults_for_account(user2_account)
        .unwrap();
    assert_eq!(
        user2_after.get(&token_resource).unwrap().balance(),
        Amount::from(1_250_000u64)
    );
    test.assert_substate_lengths_match_encoding();
}
