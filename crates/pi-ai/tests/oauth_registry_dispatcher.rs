//! Run in its own test binary: the built-in registry and dispatcher are process-wide.
use pi_ai::http::{fetch_with_options, install_default_fetch};
use pi_ai::oauth::{OAuthCredentials, get_oauth_provider};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;

fn install_proxy_dispatcher(proxy: &TcpListener) {
    let url = format!("http://{}", proxy.local_addr().unwrap());
    pi_js_compat::process_env::set("https_proxy", &url);
    pi_js_compat::process_env::set("no_proxy", "");
    install_default_fetch(fetch_with_options(Default::default()).unwrap());
}

async fn read_connect_line(proxy: &TcpListener) -> String {
    let (stream, _) = proxy.accept().await.unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).await.unwrap();
    line
}

#[tokio::test]
async fn builtin_oauth_refresh_uses_dispatcher_installed_after_registry_init() {
    let bootstrap_proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    install_proxy_dispatcher(&bootstrap_proxy);
    let provider = get_oauth_provider("anthropic").expect("built-in OAuth provider");

    let active_proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    install_proxy_dispatcher(&active_proxy);
    let refresh = provider.refresh_token(OAuthCredentials::new("test-refresh", "expired-access", 0.0));
    let connect_line = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            line = read_connect_line(&active_proxy) => line,
            line = read_connect_line(&bootstrap_proxy) => panic!("OAuth refresh used the bootstrap proxy: {line:?}"),
            result = refresh => panic!("OAuth refresh finished before reaching either proxy: {result:?}"),
        }
    })
    .await
    .expect("OAuth refresh must reach a loopback proxy");
    assert_eq!(connect_line, "CONNECT platform.claude.com:443 HTTP/1.1\r\n");
}
