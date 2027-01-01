//! Shared Bot v2 PR 1: local-only User ID keys, device link offers/answers,
//! and DeviceGrant persistence.

use serde_json::json;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, WorkspaceScope,
};
use zeron_proto::{DeviceLinkAnswer, DeviceLinkOffer, UserId};
use zeron_rpc::methods;

fn host_config(dir: &std::path::Path, port: u16) -> EngineConfig {
    EngineConfig {
        data_dir: dir.to_path_buf(),
        edge_url: "http://127.0.0.1:1".into(),
        edge_token: None,
        ipc_port: 0,
        default_harness: HarnessId::Mock,
        org_id: None,
        direct: Some(DirectServeConfig::new(port).with_bind(DirectBind::Loopback)),
        direct_host: None,
        direct_hosts_file: None,
    }
}

async fn assemble(dir: &std::path::Path, device_id: &str) -> EngineRuntime {
    std::fs::write(dir.join("device-id"), device_id).expect("device id");
    let config = host_config(dir, 0);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("local profile");
    Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("engine assembles")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_link_rpc_links_a_new_device_and_rejects_tampered_answers() {
    let holding_dir = tempfile::tempdir().unwrap();
    let new_dir = tempfile::tempdir().unwrap();
    let holding = assemble(holding_dir.path(), "device-holding").await;
    let new_device = assemble(new_dir.path(), "device-new").await;
    let holding_rpc = zeron_rpc::memory_client(holding.core().rpc_service());
    let new_rpc = zeron_rpc::memory_client(new_device.core().rpc_service());

    // Before linking, neither side has a User ID.
    assert_eq!(
        new_rpc.call(methods::GET_USER_ID, json!({})).await.unwrap(),
        json!({"userId": null, "userPublicKey": null})
    );

    // Holding device creates its User ID; creating again is stable.
    let created = holding_rpc
        .call(methods::CREATE_USER_ID, json!({}))
        .await
        .unwrap();
    let user_id: UserId = serde_json::from_value(created["userId"].clone()).unwrap();
    assert!(user_id.is_valid());
    assert_eq!(
        created["userId"],
        json!(
            zeron_engine::user_identity::user_id_from_public_key(
                created["userPublicKey"].as_str().unwrap()
            )
            .unwrap()
            .as_str()
        )
    );
    assert_eq!(
        holding_rpc
            .call(methods::CREATE_USER_ID, json!({}))
            .await
            .unwrap(),
        created
    );

    // New device makes an offer; it has no user key, so its local approval
    // is refused (no holding device can issue a grant from here).
    let offer_value = new_rpc
        .call(
            methods::CREATE_DEVICE_LINK_OFFER,
            json!({"deviceName": "New Laptop", "platform": "macos"}),
        )
        .await
        .unwrap();
    let offer: DeviceLinkOffer = serde_json::from_value(offer_value.clone()).unwrap();
    assert_eq!(offer.device_id, "device-new");
    assert!(!offer.nonce.is_empty());
    let no_holding = new_rpc
        .call(
            methods::APPROVE_DEVICE_LINK_OFFER,
            json!({"offer": offer_value}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(no_holding.contains("no user key"), "{no_holding}");
    assert_eq!(
        new_rpc
            .call(methods::LIST_DEVICE_GRANTS, json!({}))
            .await
            .unwrap(),
        json!({"grants": []})
    );

    // The holding device signs the answer. The answer carries no secret key.
    let answer_value = holding_rpc
        .call(
            methods::APPROVE_DEVICE_LINK_OFFER,
            json!({"offer": offer_value}),
        )
        .await
        .unwrap();
    let answer: DeviceLinkAnswer = serde_json::from_value(answer_value.clone()).unwrap();
    assert_eq!(answer.nonce, offer.nonce);
    assert_eq!(answer.grant.user_id, user_id);
    assert_eq!(answer.grant.device_id, "device-new");
    assert_eq!(answer.grant.device_public_key, offer.device_public_key);
    let answer_text = serde_json::to_string(&answer).unwrap();
    assert!(!answer_text.contains("PRIVATE KEY"));

    // Any one changed link field is rejected and saves nothing.
    let mut bad = answer.clone();
    bad.nonce = "not-the-offer-nonce".into();
    assert!(
        new_rpc
            .call(
                methods::ACCEPT_DEVICE_LINK_ANSWER,
                json!({"answer": serde_json::to_value(&bad).unwrap()}),
            )
            .await
            .is_err()
    );
    let mut bad = answer.clone();
    bad.grant.device_id = "another-device".into();
    assert!(
        new_rpc
            .call(
                methods::ACCEPT_DEVICE_LINK_ANSWER,
                json!({"answer": serde_json::to_value(&bad).unwrap()}),
            )
            .await
            .is_err()
    );
    let mut bad = answer.clone();
    bad.grant.device_public_key = offer.device_public_key.clone();
    bad.grant.device_public_key.push('x');
    assert!(
        new_rpc
            .call(
                methods::ACCEPT_DEVICE_LINK_ANSWER,
                json!({"answer": serde_json::to_value(&bad).unwrap()}),
            )
            .await
            .is_err()
    );
    let mut bad = answer.clone();
    bad.grant.user_id = UserId::new(format!("uid:{}", "1".repeat(64)));
    assert!(
        new_rpc
            .call(
                methods::ACCEPT_DEVICE_LINK_ANSWER,
                json!({"answer": serde_json::to_value(&bad).unwrap()}),
            )
            .await
            .is_err()
    );
    assert_eq!(
        new_rpc
            .call(methods::LIST_DEVICE_GRANTS, json!({}))
            .await
            .unwrap(),
        json!({"grants": []})
    );

    // The genuine answer is saved on the new device.
    let accepted = new_rpc
        .call(
            methods::ACCEPT_DEVICE_LINK_ANSWER,
            json!({"answer": answer_value}),
        )
        .await
        .unwrap();
    assert_eq!(accepted["grantId"], json!(answer.grant.grant_id));
    assert_eq!(accepted["grant"]["grantId"], json!(answer.grant.grant_id));
    assert_eq!(accepted["userId"], json!(user_id.as_str()));
    let listed = new_rpc
        .call(methods::LIST_DEVICE_GRANTS, json!({}))
        .await
        .unwrap();
    assert_eq!(listed["grants"].as_array().unwrap().len(), 1);
    assert_eq!(listed["grants"][0]["grantId"], json!(answer.grant.grant_id));
    assert_eq!(
        new_rpc.call(methods::GET_USER_ID, json!({})).await.unwrap()["userId"],
        json!(user_id.as_str())
    );

    // Key files are 0600; grants.json is 0600 too.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [
            holding_dir.path().join("identity/user-key"),
            new_dir.path().join("identity/device-key"),
            new_dir.path().join("identity/grants.json"),
        ] {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{path:?}");
        }
    }

    // All these RPCs are local-only.
    for method in [
        methods::CREATE_USER_ID,
        methods::GET_USER_ID,
        methods::CREATE_DEVICE_LINK_OFFER,
        methods::APPROVE_DEVICE_LINK_OFFER,
        methods::ACCEPT_DEVICE_LINK_ANSWER,
        methods::LIST_DEVICE_GRANTS,
    ] {
        assert!(zeron_rpc::local_only(method), "{method}");
    }
}
