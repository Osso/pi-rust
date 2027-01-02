use super::super::computer_use::start_target;
use super::*;

/// The command on a linked host reaches the hub, and the hub knows the host from the link.
#[tokio::test]
async fn requests_of_a_linked_host_are_answered_by_the_hub() {
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    hub.set_server_settings(json!({"hub":"origin"}));
    let mut command = hub.server_command();
    command.env("PI_SERVER_HOST_ID", "origin");
    let (mut server, mut client) = launch(&hub, &mut command).await;
    let (mut spoke, _local) = start_target(&hub, &target, &mut client).await;
    let refusal = async |fixture: &RealDaemonFixture| {
        let output = fixture
            .server_command()
            .args(["requests", "list"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    let linked = refusal(&target).await;
    assert!(linked.contains("no trackerHosts entry for target"), "{linked}");
    let on_the_hub = refusal(&hub).await;
    assert!(on_the_hub.contains("On the host, use lt"), "{on_the_hub}");
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}
