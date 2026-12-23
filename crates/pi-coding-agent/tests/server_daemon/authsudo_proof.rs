use super::*;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

fn signed(key: &Ed25519KeyPair, hello: &Value, action: &str, index: u8) -> Value {
    let time = pi_js_compat::date::js_now_millis() as u64 - if index == 99 { 120_000 } else { 0 };
    let nonce = STANDARD.encode([index; 16]);
    let payload = json!([
        "pi-authsudo-v1",
        hello["hostId"],
        hello["serverInstanceId"],
        "req",
        "session_grants",
        action,
        "missing",
        "",
        "",
        time,
        nonce
    ]);
    let signature = STANDARD.encode(key.sign(payload.to_string().as_bytes()).as_ref());
    json!({"id":"req","type":"session_grants","source":"authsudo","action":action,"sessionId":"missing",
        "authsudoProof":{"signature":signature,"issuedAtMs":time,"nonce":nonce}})
}

#[tokio::test]
async fn pinned_authsudo_requires_a_fresh_signature_before_session_lookup() {
    let fixture = RealDaemonFixture::new();
    let key = Ed25519KeyPair::generate().unwrap();
    fixture.set_server_settings(json!({"authsudoPublicKey":STANDARD.encode(key.public_key().as_ref())}));
    let (mut server, mut client) = fixture.start().await;
    let hello = daemon_data(daemon_request(&mut client, json!({"type":"hello","id":"hi","version":1})).await);
    assert_eq!(hello["authsudoProofRequired"], true);
    let stale = signed(&key, &hello, "list", 99);
    let mut old = hello.clone();
    old["serverInstanceId"] = json!("prior-server");
    for invalid in [stale, signed(&key, &old, "list", 98)] {
        assert_eq!(
            daemon_request(&mut client, invalid).await["error"]["code"],
            "not_allowed"
        );
    }
    for (i, action) in ["list", "grant", "revoke", "list_config_access", "revoke_config_access"]
        .into_iter()
        .enumerate()
    {
        let request = signed(&key, &hello, action, i as u8);
        let mut unsigned = request.clone();
        unsigned.as_object_mut().unwrap().remove("authsudoProof");
        let mut changed = request.clone();
        changed["sessionId"] = json!("different");
        for invalid in [unsigned, changed] {
            assert_eq!(
                daemon_request(&mut client, invalid).await["error"]["code"],
                "not_allowed"
            );
        }
        let accepted = daemon_request(&mut client, request.clone()).await;
        assert_eq!(accepted["error"]["code"], "not_found", "{accepted}");
        assert_eq!(
            daemon_request(&mut client, request).await["error"]["code"],
            "not_allowed"
        );
    }
    fixture.stop(&mut server).await;
}
