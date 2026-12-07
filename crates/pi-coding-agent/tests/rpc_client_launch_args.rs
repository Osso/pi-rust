use crate::shared_executable_script as executable_script;

use pi_coding_agent::modes::rpc::{RpcClient, RpcClientOptions, RpcCommandBody};

#[tokio::test]
async fn rpc_client_honors_the_runtime_executable_and_argument_order() {
    // Frozen rpc-client.ts:98-106 uses executablePath, then nodeArgs/cliPath/mode/provider/model/args.
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime.py");
    executable_script::write_executable_script(
        &path,
        "#!/usr/bin/python3\nimport json,sys,os\nfor line in sys.stdin:\n c=json.loads(line)\n print(json.dumps({'id':c['id'],'type':'response','command':c['type'],'success':True,'data':{'argv':sys.argv[1:],'env':os.environ['PI_RPC_TOKEN']}}),flush=True)\n",
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let client = RpcClient::new(RpcClientOptions {
        executable_path: Some(path.to_str().unwrap().into()),
        cli_path: Some("entry".into()),
        node_args: vec!["runtime-flag".into()],
        provider: Some("provider".into()),
        model: Some("model".into()),
        args: vec!["extra".into()],
        env: [("PI_RPC_TOKEN".into(), "private".into())].into_iter().collect(),
        ..Default::default()
    });
    client.start().await.unwrap();
    let response = client.send(RpcCommandBody::GetState).await.unwrap();
    client.stop().await.unwrap();
    assert_eq!(
        response.get("data"),
        Some(
            &pi_js_compat::js_json!({"argv":["runtime-flag","entry","--mode","rpc","--provider","provider","--model","model","extra"],"env":"private"})
        )
    );
}
